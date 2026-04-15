use crate::error::Result;
use serde_json::json;
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
    time::Instant,
};

pub struct CastWriter {
    out: BufWriter<File>,
    started: Instant,
}

impl CastWriter {
    pub fn new(path: &Path, cols: u16, rows: u16) -> Result<Self> {
        let file = File::create(path)?;
        let mut out = BufWriter::new(file);
        let header = json!({
            "version": 2,
            "width": cols,
            "height": rows,
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            "env": { "TERM": "xterm-256color" }
        });
        writeln!(out, "{}", header)?;
        Ok(Self { out, started: Instant::now() })
    }

    pub fn event(&mut self, kind: &str, data: &[u8]) -> Result<()> {
        let elapsed = self.started.elapsed().as_secs_f64();
        let text = String::from_utf8_lossy(data);
        let ev = json!([elapsed, kind, text.as_ref()]);
        writeln!(self.out, "{}", ev)?;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<()> {
        self.out.flush()?;
        Ok(())
    }
}
