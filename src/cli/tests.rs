use super::*;

/// A console writing into buffers.
fn captured() -> (Console, Arc<Mutex<Vec<u8>>>) {
    #[derive(Clone)]
    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let err = Arc::new(Mutex::new(Vec::new()));
    let console =
        Console::with_streams(Box::new(std::io::sink()), Box::new(Shared(err.clone())), Box::new(std::io::empty()));
    (console, err)
}

#[test]
fn a_failed_extraction_is_reported_and_the_run_goes_on() {
    // the fork's test_cli_examine_error, whose extraction raises
    let (console, err) = captured();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = guarded(&console, || panic!("kaboom"));
    std::panic::set_hook(previous);
    assert!(result.is_none());
    assert!(String::from_utf8_lossy(&err.lock().unwrap()).contains("kaboom"));
    assert_eq!(guarded(&console, || Some("text".to_owned())).as_deref(), Some("text"));
}

#[test]
fn lines_as_a_text_file_reads_them() {
    assert_eq!(file_lines("a\nb\r\nc\rd"), ["a", "b", "c", "d"]);
    assert_eq!(file_lines("a\n\n"), ["a", ""]);
    assert!(file_lines("").is_empty());
}

#[test]
fn relative_paths() {
    assert_eq!(relative_path("/a/b/c.html", "/a"), PathBuf::from("b/c.html"));
    assert_eq!(relative_path("/a/c.html", "/a/b"), PathBuf::from("../c.html"));
    assert_eq!(relative_path("input/x.html", "input"), PathBuf::from("x.html"));
}
