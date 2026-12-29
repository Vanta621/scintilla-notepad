use std::sync::Arc;
use std::time::{Duration, Instant};

use ropey::Rope;

use super::mock::MockClipboard;
use super::*;

fn hub() -> (Arc<MockClipboard>, Arc<ClipboardHub>) {
    let os = Arc::new(MockClipboard::default());
    let hub = ClipboardHub::new(os.clone());
    (os, hub)
}

fn text_of(pasted: Pasted) -> String {
    match pasted {
        Pasted::Text(rope) => rope.to_string(),
        other => panic!("expected text, got {other:?}"),
    }
}

#[test]
fn a_write_is_read_back_and_shared_without_a_copy() {
    let (os, hub) = hub();
    hub.write_now(Rope::from_str("one\ntwo")).expect("write");
    assert_eq!(os.text().as_deref(), Some("one\r\ntwo"));
    let opens = os.state().opens;
    assert_eq!(
        hub.internal_rope().expect("current").to_string(),
        "one\ntwo"
    );
    assert_eq!(os.state().opens, opens, "the in-app copy needs no read");
    let read = hub.read(None, UI_OPEN_BUDGET, &CancelFlag::default(), None);
    assert_eq!(text_of(read.expect("read")), "one\ntwo");
}

#[test]
fn a_held_clipboard_is_retried_until_it_frees() {
    let (os, hub) = hub();
    os.state().busy_opens = 3;
    hub.write_now(Rope::from_str("x"))
        .expect("third retry wins");
    assert_eq!(os.text().as_deref(), Some("x"));
}

#[test]
fn a_clipboard_held_past_the_deadline_is_reported_as_busy() {
    let (os, hub) = hub();
    os.state().busy_opens = u32::MAX;
    let started = Instant::now();
    let error = hub.write_now(Rope::from_str("x")).expect_err("held");
    assert!(matches!(error, ClipboardError::Busy(_)), "{error}");
    assert!(started.elapsed() >= UI_OPEN_BUDGET);
    assert!(started.elapsed() < UI_OPEN_BUDGET + Duration::from_secs(1));
    assert!(hub.internal_rope().is_none());
}

#[test]
fn a_background_write_never_clobbers_a_newer_clipboard() {
    let (os, hub) = hub();
    let pending = hub.begin_write(Rope::from_str("mine"));
    os.copied_elsewhere("theirs");
    let error = hub.run_write(pending).expect_err("stale");
    assert!(matches!(error, ClipboardError::Superseded), "{error}");
    assert_eq!(os.text().as_deref(), Some("theirs"));
    assert_eq!(os.state().writes, 0);
    assert!(hub.internal_rope().is_none(), "theirs is newer");
    assert!(!hub.is_writing());
}

#[test]
fn a_newer_copy_cancels_the_one_in_flight() {
    let (os, hub) = hub();
    let old = hub.begin_write(Rope::from_str("old"));
    let new = hub.begin_write(Rope::from_str("new"));
    assert!(matches!(hub.run_write(old), Err(ClipboardError::Cancelled)));
    assert!(hub.is_writing(), "the newer write is still pending");
    hub.run_write(new).expect("write");
    assert_eq!(os.text().as_deref(), Some("new"));
    assert_eq!(os.state().writes, 1);
}

#[test]
fn a_pending_copy_is_already_pasteable_and_commits_afterwards() {
    let (_os, hub) = hub();
    let pending = hub.begin_write(Rope::from_str("big"));
    assert_eq!(hub.internal_rope().expect("in flight").to_string(), "big");
    hub.run_write(pending).expect("write");
    assert!(!hub.is_writing());
    assert_eq!(
        hub.internal_rope().expect("committed").to_string(),
        "big",
        "its own write must not make the copy look stale"
    );
}

#[test]
fn a_refused_allocation_keeps_the_copy_in_the_app() {
    let (os, hub) = hub();
    os.copied_elsewhere("before");
    os.state().refuse_alloc = true;
    let pending = hub.begin_write(Rope::from_str("huge"));
    let error = hub.run_write(pending).expect_err("refused");
    assert!(matches!(error, ClipboardError::NotEnoughMemory(_)));
    assert_eq!(os.text().as_deref(), Some("before"), "left alone");
    assert_eq!(os.state().opens, 0, "refused before taking the clipboard");
    assert_eq!(hub.internal_rope().expect("kept").to_string(), "huge");
}

#[test]
fn a_write_that_empties_and_fails_still_pastes_in_the_app() {
    let (os, hub) = hub();
    os.state().fail_set = true;
    let pending = hub.begin_write(Rope::from_str("kept"));
    let error = hub.run_write(pending).expect_err("set fails");
    assert!(matches!(error, ClipboardError::Emptied(_)));
    assert_eq!(hub.internal_rope().expect("kept").to_string(), "kept");
}

#[test]
fn a_read_that_would_not_fit_is_refused() {
    let (os, hub) = hub();
    os.copied_elsewhere("text");
    os.state().refuse_rope = true;
    let error = hub
        .read(None, UI_OPEN_BUDGET, &CancelFlag::default(), None)
        .expect_err("refused");
    assert!(matches!(error, ClipboardError::NotEnoughMemory(_)));
}

#[test]
fn the_memory_guard_is_asked_for_the_exact_utf8_length() {
    let (os, hub) = hub();
    for (text, bytes) in [("ascii\r\ntext", 10), ("終é𝄞", 9)] {
        os.copied_elsewhere(text);
        hub.read(None, UI_OPEN_BUDGET, &CancelFlag::default(), None)
            .expect("read");
        assert_eq!(os.state().rope_bytes_asked, Some(bytes), "{text:?}");
    }
}

#[test]
fn a_read_over_the_limit_is_left_for_the_background() {
    let (os, hub) = hub();
    os.copied_elsewhere("0123456789");
    let cancel = CancelFlag::default();
    let read = hub
        .read(Some(8), UI_OPEN_BUDGET, &cancel, None)
        .expect("sized");
    assert!(matches!(read, Pasted::TooLarge));
}

#[test]
fn copied_files_paste_as_their_paths() {
    let (os, hub) = hub();
    let cancel = CancelFlag::default();
    let nothing = hub
        .read(None, UI_OPEN_BUDGET, &cancel, None)
        .expect("empty");
    assert!(matches!(nothing, Pasted::Nothing));
    os.state().files = vec!["C:\\a.txt".into(), "C:\\b.txt".into()];
    assert!(hub.paste_available());
    let read = hub
        .read(None, UI_OPEN_BUDGET, &cancel, None)
        .expect("files");
    assert_eq!(text_of(read), "C:\\a.txtC:\\b.txt");
}
