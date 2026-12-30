#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod capture;
mod model;
mod native;
mod ole;
mod transfer;

#[cfg(test)]
fn test_dir() -> tempfile::TempDir {
    std::fs::create_dir_all("target").unwrap();
    tempfile::Builder::new()
        .prefix("shelf-test-")
        .tempdir_in(std::env::current_dir().unwrap().join("target"))
        .unwrap()
}

fn main() {
    let paths = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .map(|path| std::path::absolute(&path).unwrap_or(path))
        .collect::<Vec<_>>();
    match native::claim(&paths) {
        Ok(Some(_lock)) => pulse_ui::run("Shelf", move |cc, shell| app::App::new(cc, shell, paths)),
        Ok(None) => {}
        Err(e) => pulse_ui::native::message("Shelf", &format!("{e:#}")),
    }
}
