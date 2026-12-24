//! A log is begun once in a program, so this is a program of its own.

#[test]
fn what_is_told_and_a_panic_are_in_the_file() {
    let folder = tempfile::tempdir().unwrap();
    sx_log::start("engine", Some(folder.path())).unwrap();
    tracing::info!(channels = 31, "the device is there");
    let ended = std::thread::spawn(|| panic!("the sound stopped")).join();
    assert!(ended.is_err());
    let files: Vec<_> = std::fs::read_dir(folder.path())
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    let [file] = &files[..] else {
        panic!("{files:?}");
    };
    let text = std::fs::read_to_string(file).unwrap();
    for told in ["the device is there", "channels=31", "the sound stopped"] {
        assert!(text.contains(told), "{told} is not in {text}");
    }
    assert!(!text.contains('\u{1b}'), "colours in a file: {text}");
}
