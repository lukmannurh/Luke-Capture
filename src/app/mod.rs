//! Application process modes. Windows implementation is isolated here so the
//! tray process does not need to initialise egui/OpenGL.

#[cfg(windows)]
pub mod windows;
