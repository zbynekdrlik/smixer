//! `bundle <folder>` writes the installer for Windows beside the programs in
//! the folder of a package. What there is to install says `installer/app.ps1`.

fn main() -> std::io::Result<()> {
    let folder = std::env::args_os()
        .nth(1)
        .unwrap_or_else(|| "package".into());
    wstack_install::write(folder.as_ref(), env!("CARGO_PKG_VERSION"))
}
