//! Ask the window to look at new results. Threads call this instead of
//! holding the interface toolkit's own handle.
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Wake(Arc<dyn Fn() + Send + Sync>);
impl Wake {
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
    pub fn now(&self) {
        (self.0)()
    }
}
/// Wakes nobody.
impl Default for Wake {
    fn default() -> Self {
        Self::new(|| {})
    }
}
