//! Per-user install and uninstall of Scintilla. Everything written lives
//! under `HKCU` and the user's own folders; nothing needs elevation, and
//! neither `notepad.exe` nor a `UserChoice` key is ever touched.

pub mod install;
pub mod package;
pub mod registry;
pub mod shell;
