//! Installed beside Slime so a generated bridge never embeds an installation path.
pub mod compiler;
use std::os::unix::process::CommandExt;

fn main() -> Result<(), String> {
    let root = compiler::bundled_root()?.ok_or("slime-cc requires a Slime compiler bundle")?;
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(|v| v.to_str()) {
        Some("--abi-dir") => {
            println!("{}", root.join("slime-abi").display());
            Ok(())
        }
        Some("--portable-include-dir") => {
            println!("{}", root.join("include/slime-portable").display());
            Ok(())
        }
        Some(driver @ ("clang" | "clang++")) => {
            let error = compiler::bundled_command(&root, driver)?.args(args).exec();
            Err(format!("cannot execute bundled {driver}: {error}"))
        }
        _ => Err(
            "usage: slime-cc --abi-dir | slime-cc --portable-include-dir | slime-cc <clang|clang++> [arguments...]"
                .into(),
        ),
    }
}
