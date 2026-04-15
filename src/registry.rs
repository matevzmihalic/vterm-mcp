use crate::{error::VtermError, session::SessionHandle};
use dashmap::DashMap;
use std::sync::Arc;

#[derive(Default, Clone)]
pub struct SessionRegistry {
    map: Arc<DashMap<String, SessionHandle>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, handle: SessionHandle) {
        self.map.insert(handle.id.clone(), handle);
    }

    pub fn get(&self, id: &str) -> Result<SessionHandle, VtermError> {
        self.map
            .get(id)
            .map(|r| r.clone())
            .ok_or_else(|| VtermError::SessionNotFound(id.to_string()))
    }

    pub fn remove(&self, id: &str) -> Option<SessionHandle> {
        self.map.remove(id).map(|(_, v)| v)
    }

    pub fn ids(&self) -> Vec<String> {
        self.map.iter().map(|r| r.key().clone()).collect()
    }

    pub fn values(&self) -> Vec<SessionHandle> {
        self.map.iter().map(|r| r.value().clone()).collect()
    }
}
