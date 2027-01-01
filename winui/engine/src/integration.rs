use anyhow::{Context, Result, ensure};
use rusty_shelf_engine::{
    model::{self, Batch},
    transfer,
};
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn locate_fit() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let current = std::env::current_exe().ok();
    fit_path(local.as_deref(), current.as_deref().and_then(Path::parent))
}

fn fit_path(local: Option<&Path>, sibling: Option<&Path>) -> Option<PathBuf> {
    [
        local.map(|p| p.join(r"Rusty\Hub.WinUI\Rusty\apps\Fit\Fit.exe")),
        sibling
            .filter(|p| p.ends_with(r"apps\Shelf"))
            .and_then(Path::parent)
            .map(|p| p.join(r"Fit\Fit.exe")),
        local.map(|p| p.join(r"Rusty\apps\Fit\Fit.exe")),
        sibling.map(|p| p.join("Fit.exe")),
    ]
    .into_iter()
    .flatten()
    .find(|path| model::inspect(path).is_ok_and(|meta| meta.is_file()))
}

pub fn fit_command(exe: &Path, batch: &Batch) -> Result<Command> {
    batch.check(true)?;
    let length = exe.as_os_str().encode_wide().count()
        + 3
        + batch
            .paths
            .iter()
            .map(|path| path.as_os_str().encode_wide().count() + 3)
            .sum::<usize>();
    ensure!(
        batch.paths.len() <= 64 && length < 32767,
        "Select fewer files for Fit (up to 64, subject to the Windows command-line limit)."
    );
    ensure!(
        model::inspect(exe)?.is_file(),
        "Fit is no longer installed."
    );
    let mut command = Command::new(exe);
    command
        .args(&batch.paths)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

pub fn launch_fit(reviewed: &Path, batch: &Batch) -> Result<()> {
    let exe = locate_fit().context("Could not find Fit. Check again in Settings.")?;
    ensure!(
        exe == reviewed,
        "Fit's location changed. Review the handoff again."
    );
    let _program = transfer::open_file(&exe)?;
    fit_command(&exe, batch)?
        .spawn()
        .context("Could not open Fit")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn fit_prefers_the_installed_copy_and_keeps_paths_separate() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let base = dir.path();
        let sibling = base.join("Fit.exe");
        fs::write(&sibling, [])?;
        assert_eq!(fit_path(Some(base), Some(base)), Some(sibling));
        let installed = base.join(r"Rusty\apps\Fit\Fit.exe");
        fs::create_dir_all(installed.parent().unwrap())?;
        fs::write(&installed, [])?;
        assert_eq!(fit_path(Some(base), Some(base)).as_ref(), Some(&installed));
        let managed = base.join(r"Rusty\Hub.WinUI\Rusty\apps\Fit\Fit.exe");
        fs::create_dir_all(managed.parent().unwrap())?;
        fs::write(&managed, [])?;
        assert_eq!(fit_path(Some(base), Some(base)).as_ref(), Some(&managed));
        let shelf_dir = base.join(r"Rusty\Hub.WinUI\Rusty\apps\Shelf");
        assert_eq!(fit_path(None, Some(&shelf_dir)), Some(managed));
        let paths = vec![base.join("One & two.txt"), base.join("東京.png")];
        for path in &paths {
            fs::write(path, b"sample")?;
        }
        let mut batch = Batch { paths };
        let command = fit_command(&installed, &batch)?;
        assert_eq!(command.get_program(), installed.as_os_str());
        assert!(
            command
                .get_args()
                .eq(batch.paths.iter().map(|p| p.as_os_str()))
        );
        batch.paths.push(base.to_owned());
        assert!(fit_command(&installed, &batch).is_err());
        Ok(())
    }
}
