#[path = r"..\..\..\src\archive.rs"]
pub mod archive;
pub mod model;
#[path = r"..\..\..\src\transfer.rs"]
pub mod transfer;

#[cfg(test)]
fn test_dir() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap()
}
