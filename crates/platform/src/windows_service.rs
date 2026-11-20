//! Concrete `PlatformService` implementation for Windows.

use crate::{capture, secrets};
use searsub_contracts::{PlatformService, Result, VideoFrame};

/// Desktop capture (GDI) + credentials from the Windows store.
pub struct WindowsPlatformService;

impl PlatformService for WindowsPlatformService {
    fn capture_desktop(&self) -> Result<VideoFrame> {
        capture::capture_desktop()
    }

    fn store_secret(&self, name: &str, value: &str) -> Result<()> {
        secrets::store_secret(name, value)
    }

    fn read_secret(&self, name: &str) -> Result<Option<String>> {
        secrets::read_secret(name)
    }
}
