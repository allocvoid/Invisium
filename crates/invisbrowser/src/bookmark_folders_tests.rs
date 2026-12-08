//! Bookmark folders: the file (old files read, new files readable by the old reader, nothing
//! lost), the operations, and the actions with the run's token.

use super::{folder_name, MAX_FOLDERS, MAX_FOLDER_NAME};
use crate::bookmarks::Bookmarks;
use crate::library::Library;
use crate::library_pages::handle;

fn urls_in(b: &Bookmarks, folder: &str) -> Vec<String> {
    b.items().iter().filter(|x| x.folder == folder).map(|x| x.url.clone()).collect()
}

/// What the first version's reader (`Bookmarks::from_text` before folders) makes of a text.
fn old_reader(text: &str) -> Vec<(String, String)> {
    text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('\t')).map(|(u, t)| (u.to_string(), t.to_string())).collect()
}

fn sample() -> Bookmarks {
    let mut b = Bookmarks::default();
    for (u, t) in [("https://a.test/", "A"), ("https://b.test/", "B"), ("https://c.test/", "C"), ("https://d.test/", "D")] {
        assert!(b.add(u, t));
    }
    assert!(b.add_folder("Work"));
    assert!(b.add_folder("Empty"));
    assert!(b.move_to("https://b.test/", "Work"));
    assert!(b.move_to("https://d.test/", "Work"));
    b
}

#[test]
fn a_first_version_file_is_read_at_the_top_level() {
    let b = Bookmarks::from_text("# InvisBrowser bookmarks v1\nhttps://a.test/\tA\nhttps://b.test/\tB\n");
    assert_eq!(urls_in(&b, ""), ["https://a.test/", "https://b.test/"]);
    assert!(b.folders().is_empty());
}

#[test]
fn folders_survive_the_file_and_the_old_reader_still_gets_every_bookmark() {
    let b = sample();
    let text = b.to_text();
    assert!(text.starts_with("# InvisBrowser bookmarks v2\n"));
    assert!(text.contains("\n#folder\tWork\nhttps://b.test/\tB\nhttps://d.test/\tD\n#folder\tEmpty\n"), "{text}");
    let again = Bookmarks::from_text(&text);
    assert_eq!(again.folders(), ["Work", "Empty"]);
    assert_eq!(urls_in(&again, ""), ["https://a.test/", "https://c.test/"]);
    assert_eq!(urls_in(&again, "Work"), ["https://b.test/", "https://d.test/"]);
    assert_eq!(again.items().iter().find(|x| x.url == "https://d.test/").unwrap().title, "D");
    // the older code reads all four, titles whole
    let old = old_reader(&text);
    assert_eq!(old.len(), 4);
    assert!(old.contains(&("https://d.test/".to_string(), "D".to_string())));
}

#[test]
fn deleting_a_folder_keeps_its_bookmarks_at_the_top_level() {
    let mut b = sample();
    assert!(b.delete_folder("Work"));
    assert_eq!(b.folders(), ["Empty"]);
    assert_eq!(urls_in(&b, ""), ["https://a.test/", "https://c.test/", "https://b.test/", "https://d.test/"]);
    assert_eq!(b.items().len(), 4);
    assert!(!b.delete_folder("Work"));
}

#[test]
fn names_are_checked_and_renaming_keeps_the_contents() {
    let mut b = sample();
    assert!(!b.add_folder("work"), "taken, in any case");
    assert!(!b.add_folder("  \t "));
    assert!(folder_name("x\u{7}y").is_some_and(|n| !n.chars().any(char::is_control)));
    assert_eq!(folder_name(&"x".repeat(500)).unwrap().chars().count(), MAX_FOLDER_NAME);
    assert!(!b.rename_folder("Work", "EMPTY"), "another folder's name");
    assert!(!b.rename_folder("Nope", "New"));
    assert!(b.rename_folder("Work", "Jobs"));
    assert_eq!(urls_in(&b, "Jobs"), ["https://b.test/", "https://d.test/"]);
    // moves only to folders that exist; to the top level with ""
    assert!(!b.move_to("https://a.test/", "Work"));
    assert!(b.move_to("https://b.test/", ""));
    assert!(!b.move_to("https://b.test/", ""), "already there");
    assert!(!b.move_to("https://nope.test/", "Jobs"));
}

#[test]
fn up_and_down_stay_inside_the_folder() {
    let mut b = sample();
    // a, c at the top; b, d in Work: c goes up past nothing of Work
    assert!(b.shift("https://c.test/", true));
    assert_eq!(urls_in(&b, ""), ["https://c.test/", "https://a.test/"]);
    assert!(b.shift("https://b.test/", false));
    assert_eq!(urls_in(&b, "Work"), ["https://d.test/", "https://b.test/"]);
    assert!(!b.shift("https://b.test/", false), "last in its folder");
}

#[test]
fn a_hostile_file_makes_at_most_the_most_folders() {
    let mut text = String::from("# InvisBrowser bookmarks v2\n");
    for i in 0..(MAX_FOLDERS + 50) {
        text.push_str(&format!("#folder\tF{i}\nhttps://x{i}.test/\tT\n"));
    }
    text.push_str("#folder\t\nhttps://top.test/\tTop\n#folder\tf0\nhttps://again.test/\tA\n");
    let b = Bookmarks::from_text(&text);
    assert_eq!(b.folders().len(), MAX_FOLDERS);
    // past the limit, and after an empty name, bookmarks are kept at the top level
    assert_eq!(b.items().len(), MAX_FOLDERS + 52);
    assert!(urls_in(&b, "").contains(&"https://top.test/".to_string()));
    assert!(urls_in(&b, "").contains(&format!("https://x{}.test/", MAX_FOLDERS)));
    // a name seen before (any case) is that folder again
    assert_eq!(urls_in(&b, "F0"), ["https://x0.test/", "https://again.test/"]);
}

#[test]
fn folder_actions_need_the_runs_token() {
    let mut lib = Library::in_memory();
    lib.bookmarks.add("https://a.test/", "A");
    let tok = "0123456789abcdef0123456789abcdef";
    handle("invis://bookmarks/folder-new?name=Work", &mut lib, tok);
    assert!(lib.bookmarks.folders().is_empty(), "no token, nothing done");
    handle(&format!("invis://bookmarks/folder-new?name=Work&t={tok}"), &mut lib, tok);
    assert_eq!(lib.bookmarks.folders(), ["Work"]);
    handle(&format!("invis://bookmarks/move?url=https%3A%2F%2Fa.test%2F&folder=Work&t={tok}"), &mut lib, tok);
    assert_eq!(urls_in(&lib.bookmarks, "Work"), ["https://a.test/"]);
    handle(&format!("invis://bookmarks/folder-rename?folder=Work&name=Jobs&t={tok}"), &mut lib, tok);
    assert_eq!(lib.bookmarks.folders(), ["Jobs"]);
    let page = crate::library_pages::bookmarks_page(&lib, tok);
    assert!(page.contains("<h2>Jobs</h2>"));
    assert!(page.contains(&format!("invis://bookmarks/folder-delete?folder=Jobs&amp;t={tok}")));
    assert!(page.contains(&format!("invis://bookmarks/move?url=https%3A%2F%2Fa.test%2F&amp;folder=&amp;t={tok}")));
    handle(&format!("invis://bookmarks/folder-delete?folder=Jobs&t={tok}"), &mut lib, tok);
    assert!(lib.bookmarks.folders().is_empty());
    assert_eq!(urls_in(&lib.bookmarks, ""), ["https://a.test/"]);
}
