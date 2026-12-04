use crate::{
    cast::CastWriter,
    error::{Result, VtermError},
    images::{self, CELL_HEIGHT_PX, CELL_WIDTH_PX, ImageInfo},
    keys::KeyPress,
    screen::{self, ScreenDump},
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, select};
use libghostty_vt::{
    Terminal, TerminalOptions,
    key::{Action, Encoder as KeyEncoder, Event as KeyEvent},
    render::{CellIterator, RenderState, RowIterator},
    terminal::{
        ConformanceLevel, DeviceAttributeFeature, DeviceAttributes, DeviceType,
        PrimaryDeviceAttributes, SecondaryDeviceAttributes, SizeReportSize,
        TertiaryDeviceAttributes,
    },
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use std::{
    io::Write,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub command: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    pub mirror_path: String,
}

pub struct StartParams {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    pub record_cast: Option<PathBuf>,
}

pub struct WaitMatch {
    pub row: u16,
    pub col: u16,
    pub matched: String,
}

pub enum Cmd {
    GetScreen {
        include_styles: bool,
        include_images: bool,
        reply: oneshot::Sender<Result<ScreenDump>>,
    },
    GetImage {
        image_id: u32,
        reply: oneshot::Sender<Result<(ImageInfo, Vec<u8>)>>,
    },
    SendKeys {
        keys: Vec<KeyPress>,
        reply: oneshot::Sender<Result<()>>,
    },
    SendText {
        text: String,
        reply: oneshot::Sender<Result<()>>,
    },
    WaitForText {
        pattern: String,
        regex: bool,
        deadline: Instant,
        reply: oneshot::Sender<Result<WaitMatch>>,
    },
    Info {
        reply: oneshot::Sender<SessionInfo>,
    },
    Shutdown,
}

#[derive(Clone)]
pub struct SessionHandle {
    pub id: String,
    pub command: String,
    pub cols: u16,
    pub rows: u16,
    pub mirror_path: String,
    cmd_tx: Sender<Cmd>,
}

/// Named pipe that mirrors raw PTY output for live viewing via `cat`.
/// Opened O_RDWR|O_NONBLOCK so writes never block: if no reader is draining
/// and the 64KB kernel pipe buffer fills, further bytes are dropped silently.
struct MirrorFifo {
    path: PathBuf,
    fd: std::os::fd::OwnedFd,
}

impl MirrorFifo {
    fn create(id: &str) -> Result<Self> {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(format!("/tmp/vterm-{id}.pipe"));
        let _ = std::fs::remove_file(&path);
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|e| VtermError::Other(format!("fifo path nul: {e}")))?;
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        if rc != 0 {
            return Err(VtermError::Io(std::io::Error::last_os_error()));
        }
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            let _ = std::fs::remove_file(&path);
            return Err(VtermError::Io(err));
        }
        let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        Ok(Self { path, fd })
    }

    fn write(&self, data: &[u8]) {
        use std::os::fd::AsRawFd;
        let mut off = 0;
        while off < data.len() {
            let n = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    data[off..].as_ptr().cast(),
                    data.len() - off,
                )
            };
            if n <= 0 {
                return;
            }
            off += n as usize;
        }
    }
}

impl Drop for MirrorFifo {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl SessionHandle {
    pub async fn send(&self, cmd: Cmd) -> Result<()> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| VtermError::SessionClosed)
    }

    pub async fn get_screen(
        &self,
        include_styles: bool,
        include_images: bool,
    ) -> Result<ScreenDump> {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::GetScreen { include_styles, include_images, reply: tx }).await?;
        rx.await.map_err(|_| VtermError::SessionClosed)?
    }

    pub async fn get_image(&self, image_id: u32) -> Result<(ImageInfo, Vec<u8>)> {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::GetImage { image_id, reply: tx }).await?;
        rx.await.map_err(|_| VtermError::SessionClosed)?
    }

    pub async fn send_keys(&self, keys: Vec<KeyPress>) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::SendKeys { keys, reply: tx }).await?;
        rx.await.map_err(|_| VtermError::SessionClosed)?
    }

    pub async fn send_text(&self, text: String) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::SendText { text, reply: tx }).await?;
        rx.await.map_err(|_| VtermError::SessionClosed)?
    }

    pub async fn wait_for_text(
        &self,
        pattern: String,
        regex: bool,
        timeout: Duration,
    ) -> Result<WaitMatch> {
        let (tx, rx) = oneshot::channel();
        let deadline = Instant::now() + timeout;
        self.send(Cmd::WaitForText {
            pattern,
            regex,
            deadline,
            reply: tx,
        })
        .await?;
        rx.await.map_err(|_| VtermError::SessionClosed)?
    }

    pub async fn info(&self) -> Result<SessionInfo> {
        let (tx, rx) = oneshot::channel();
        self.send(Cmd::Info { reply: tx }).await?;
        Ok(rx.await.map_err(|_| VtermError::SessionClosed)?)
    }

    pub async fn shutdown(&self) {
        let _ = self.cmd_tx.send(Cmd::Shutdown);
    }
}

struct PendingWait {
    pattern: String,
    regex: bool,
    deadline: Instant,
    reply: oneshot::Sender<Result<WaitMatch>>,
}

/// Spawn a new session. Returns an async handle backed by a dedicated OS thread.
pub fn spawn_session(p: StartParams) -> Result<SessionHandle> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: p.rows,
            cols: p.cols,
            pixel_width: p.cols.saturating_mul(CELL_WIDTH_PX as u16),
            pixel_height: p.rows.saturating_mul(CELL_HEIGHT_PX as u16),
        })
        .map_err(|e| VtermError::Other(format!("openpty: {e}")))?;

    let mut builder = CommandBuilder::new(&p.command);
    builder.args(&p.args);
    if let Some(cwd) = &p.cwd {
        builder.cwd(cwd);
    }
    for (k, v) in &p.env {
        builder.env(k, v);
    }
    if !p.env.iter().any(|(k, _)| k == "TERM") {
        builder.env("TERM", "xterm-256color");
    }

    let child = pair
        .slave
        .spawn_command(builder)
        .map_err(|e| VtermError::Other(format!("spawn: {e}")))?;
    drop(pair.slave);

    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| VtermError::Other(format!("clone reader: {e}")))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| VtermError::Other(format!("take writer: {e}")))?;

    let mirror = MirrorFifo::create(&p.id)?;
    let mirror_path = mirror.path.to_string_lossy().into_owned();

    let (bytes_tx, bytes_rx) = crossbeam_channel::bounded::<Vec<u8>>(64);
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<Cmd>();

    // Reader thread: blocking reads → bytes channel.
    let rtx = bytes_tx.clone();
    thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 8192];
        loop {
            match std::io::Read::read(&mut reader, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if rtx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    drop(bytes_tx);

    let id = p.id.clone();
    let command_line = p.command.clone();
    let cols = p.cols;
    let rows = p.rows;
    let record_cast = p.record_cast.clone();

    // Session thread: owns Terminal (not Send), writer, key encoder.
    thread::spawn(move || {
        if let Err(e) = run_session(
            id,
            command_line,
            cols,
            rows,
            child,
            pair.master,
            writer,
            bytes_rx,
            cmd_rx,
            record_cast,
            mirror,
        ) {
            tracing::error!("session thread exited with error: {e}");
        }
    });

    Ok(SessionHandle {
        id: p.id,
        command: p.command,
        cols: p.cols,
        rows: p.rows,
        mirror_path,
        cmd_tx,
    })
}

fn run_session(
    id: String,
    command_line: String,
    cols: u16,
    rows: u16,
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    mut writer: Box<dyn Write + Send>,
    bytes_rx: Receiver<Vec<u8>>,
    cmd_rx: Receiver<Cmd>,
    record_cast: Option<PathBuf>,
    mirror: MirrorFifo,
) -> Result<()> {
    let mut terminal = Terminal::new(TerminalOptions {
        cols,
        rows,
        max_scrollback: 1000,
    })?;
    // Give the terminal a virtual cell size so kitty graphics placements can
    // be mapped between pixels and cells, and size reports include pixels.
    terminal.resize(cols, rows, CELL_WIDTH_PX, CELL_HEIGHT_PX)?;

    // Enable the kitty graphics protocol. PNG decoding is a thread-local
    // hook, so install it on this (the terminal-owning) thread.
    images::install_png_decoder()?;
    terminal
        .set_kitty_image_storage_limit(images::STORAGE_LIMIT_BYTES)?
        .set_kitty_image_from_file_allowed(true)?
        .set_kitty_image_from_temp_file_allowed(true)?
        .set_kitty_image_from_shared_mem_allowed(true)?;

    // Answer XTWINOPS size queries (CSI 14/16/18 t) with the virtual pixel
    // geometry, so image tools that ask the terminal directly size correctly.
    terminal.on_size(move |_t| {
        Some(SizeReportSize {
            rows,
            columns: cols,
            cell_width: CELL_WIDTH_PX,
            cell_height: CELL_HEIGHT_PX,
        })
    })?;
    // Provide a pty_write effect so queries from TUI apps (DA1, size reports, etc.)
    // get answered back down the pipe.
    //
    // We can't share `writer` with the callback — the callback borrows `&mut terminal`.
    // Instead, buffer replies and flush after vt_write.
    let reply_buf: Arc<std::sync::Mutex<Vec<u8>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rb = reply_buf.clone();
    terminal.on_pty_write(move |_t, data| {
        if let Ok(mut g) = rb.lock() {
            g.extend_from_slice(data);
        }
    })?;

    // Do not advertise SIXEL: libghostty-vt does not implement it, so apps
    // that probe DA1 would send image data that is silently dropped. Kitty
    // graphics is not advertised via DA1 either; apps detect it with the
    // kitty APC query (`a=q`), which libghostty-vt answers.
    terminal.on_device_attributes(move |_t| {
        Some(DeviceAttributes {
            primary: PrimaryDeviceAttributes::new(
                ConformanceLevel::VT420,
                &[
                    DeviceAttributeFeature::COLUMNS_132,
                    DeviceAttributeFeature::ANSI_COLOR,
                ],
            ),
            secondary: SecondaryDeviceAttributes {
                device_type: DeviceType::VT420,
                firmware_version: 0,
                rom_cartridge: 0,
            },
            tertiary: TertiaryDeviceAttributes::default(),
        })
    })?;

    let mut encoder = KeyEncoder::new()?;
    let mut key_ev = KeyEvent::new()?;
    let mut render_state = RenderState::new()?;
    let mut row_it = RowIterator::new()?;
    let mut cell_it = CellIterator::new()?;

    let mut cast = match record_cast {
        Some(p) => Some(CastWriter::new(&p, cols, rows)?),
        None => None,
    };

    let mut pending: Vec<PendingWait> = Vec::new();

    loop {
        // Compute next wake-up for pending waits.
        let next_deadline = pending.iter().map(|p| p.deadline).min();
        let timeout = next_deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_millis(250));

        select! {
            recv(bytes_rx) -> msg => match msg {
                Ok(bytes) => {
                    mirror.write(&bytes);
                    terminal.vt_write(&bytes);
                    // Flush any responses the terminal queued.
                    let replies: Vec<u8> = {
                        let mut g = reply_buf.lock().unwrap();
                        std::mem::take(&mut *g)
                    };
                    if !replies.is_empty() {
                        let _ = writer.write_all(&replies);
                        let _ = writer.flush();
                        if let Some(c) = cast.as_mut() {
                            let _ = c.event("i", &replies);
                        }
                    }
                    if let Some(c) = cast.as_mut() {
                        let _ = c.event("o", &bytes);
                    }
                    resolve_pending(&mut pending, &terminal, &mut render_state, &mut row_it, &mut cell_it);
                }
                Err(_) => {
                    // Reader closed — child exited.
                    fail_pending(&mut pending, VtermError::SessionClosed);
                    break;
                }
            },
            recv(cmd_rx) -> msg => match msg {
                Ok(Cmd::Shutdown) => {
                    let _ = child.kill();
                    fail_pending(&mut pending, VtermError::SessionClosed);
                    break;
                }
                Ok(Cmd::GetScreen { include_styles, include_images, reply }) => {
                    let dump = screen::snapshot(
                        &terminal, &mut render_state, &mut row_it, &mut cell_it,
                        include_styles, include_images);
                    let _ = reply.send(dump);
                }
                Ok(Cmd::GetImage { image_id, reply }) => {
                    let _ = reply.send(images::fetch(&terminal, image_id));
                }
                Ok(Cmd::SendText { text, reply }) => {
                    let res = writer.write_all(text.as_bytes())
                        .and_then(|_| writer.flush())
                        .map_err(VtermError::Io);
                    if let Some(c) = cast.as_mut() {
                        let _ = c.event("i", text.as_bytes());
                    }
                    let _ = reply.send(res);
                }
                Ok(Cmd::SendKeys { keys, reply }) => {
                    let mut buf: Vec<u8> = Vec::with_capacity(32);
                    encoder.set_options_from_terminal(&terminal);
                    let mut err: Option<VtermError> = None;
                    for kp in keys {
                        key_ev.set_action(Action::Press).set_key(kp.key).set_mods(kp.mods);
                        if let Some(ref s) = kp.utf8 {
                            key_ev.set_utf8(Some(s.as_str()));
                        } else {
                            key_ev.set_utf8::<&str>(None);
                        }
                        buf.clear();
                        if let Err(e) = encoder.encode_to_vec(&key_ev, &mut buf) {
                            err = Some(VtermError::Ghostty(e));
                            break;
                        }
                        if let Err(e) = writer.write_all(&buf) {
                            err = Some(VtermError::Io(e));
                            break;
                        }
                        if let Some(c) = cast.as_mut() {
                            let _ = c.event("i", &buf);
                        }
                    }
                    let res = if let Some(e) = err { Err(e) } else {
                        writer.flush().map_err(VtermError::Io)
                    };
                    let _ = reply.send(res);
                }
                Ok(Cmd::WaitForText { pattern, regex, deadline, reply }) => {
                    // Check immediately first.
                    if let Ok(dump) = screen::snapshot(
                        &terminal, &mut render_state, &mut row_it, &mut cell_it, false, false) {
                        if let Some((row, col, m)) = screen::find(&dump.lines, &pattern, regex) {
                            let _ = reply.send(Ok(WaitMatch { row, col, matched: m }));
                            continue;
                        }
                    }
                    pending.push(PendingWait { pattern, regex, deadline, reply });
                }
                Ok(Cmd::Info { reply }) => {
                    let alive = match child.try_wait() {
                        Ok(None) => true,
                        _ => false,
                    };
                    let _ = reply.send(SessionInfo {
                        id: id.clone(),
                        command: command_line.clone(),
                        cols, rows, alive,
                        mirror_path: mirror.path.to_string_lossy().into_owned(),
                    });
                }
                Err(_) => break,
            },
            default(timeout) => {
                // Timeout tick — expire waits past deadline.
            }
        }

        // Expire past-deadline waits.
        let now = Instant::now();
        let mut i = 0;
        while i < pending.len() {
            if pending[i].deadline <= now {
                let w = pending.remove(i);
                let _ = w.reply.send(Err(VtermError::WaitTimeout));
            } else {
                i += 1;
            }
        }

        // Detect child exit.
        if matches!(cmd_rx.try_recv(), Err(TryRecvError::Disconnected)) {
            break;
        }
    }

    if let Some(mut c) = cast {
        let _ = c.flush();
    }
    Ok(())
}

fn resolve_pending<'a>(
    pending: &mut Vec<PendingWait>,
    terminal: &Terminal<'a, 'a>,
    render_state: &mut RenderState<'a>,
    row_it: &mut RowIterator<'a>,
    cell_it: &mut CellIterator<'a>,
) {
    if pending.is_empty() {
        return;
    }
    let Ok(dump) = screen::snapshot(terminal, render_state, row_it, cell_it, false, false) else {
        return;
    };
    let mut i = 0;
    while i < pending.len() {
        if let Some((row, col, m)) = screen::find(&dump.lines, &pending[i].pattern, pending[i].regex)
        {
            let w = pending.remove(i);
            let _ = w.reply.send(Ok(WaitMatch { row, col, matched: m }));
        } else {
            i += 1;
        }
    }
}

fn fail_pending(pending: &mut Vec<PendingWait>, err: VtermError) {
    for w in pending.drain(..) {
        let _ = w.reply.send(Err(match &err {
            VtermError::SessionClosed => VtermError::SessionClosed,
            _ => VtermError::SessionClosed,
        }));
    }
}
