//! A program that lets itself be seen, heard and used by any other, and
//! its viewer. Neither knows what the other is, and neither has to
//! be asynchronous: each side runs its calls in a thread of its own.
//!
//! - [`program`]: the side of the program.
//! - [`viewer`]: the side of the viewer.

mod picture;
pub mod program;
mod sound;
pub mod viewer;

pub use oiof_interface as interface;
pub use oiof_opcp::{Desktop, Env, Object, ProgramId};
pub use picture::Picture;

/// Runs what `start` gives in a thread of its own until it ends.
fn in_a_thread<Work: std::future::Future<Output = ()>>(
    name: &str,
    start: impl FnOnce() -> Work + Send + 'static,
) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    std::thread::Builder::new().name(name.into()).spawn(move || runtime.block_on(async { start().await }))?;
    Ok(())
}
