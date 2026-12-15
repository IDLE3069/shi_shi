use super::*;
use shishi_acp::client::PermissionOption;

#[test]
fn composer_encodes_url_bytes() {
    assert_eq!(encode("a b/中"), "a%20b%2F%E4%B8%AD");
    assert_eq!(encode("AZaz09-._~'&?%\\"), "AZaz09-._~%27%26%3F%25%5C");
    assert_eq!(
        draft_url(Path::new(r"C:\work & stuff"), "a/中"),
        "codex://threads/new?path=C%3A%5Cwork%20%26%20stuff&prompt=a%2F%E4%B8%AD"
    );
    assert_eq!(draft_url(Path::new("/test"), "x"), "codex://threads/new?path=%2Ftest&prompt=x");
}

#[test]
fn opencode_projects_list_active_local_directories_once_in_client_order() {
    let home = crate::testing::temp_dir("opencode-projects");
    let db = home.join("opencode.db");
    assert!(opencode_projects(&db).unwrap().is_empty());
    assert!(!db.exists());
    let work = home.join("work");
    let other = home.join("other");
    let hidden = home.join("archived");
    for dir in [&work, &other, &hidden] {
        std::fs::create_dir(dir).unwrap();
    }
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE project (id TEXT, name TEXT, worktree TEXT, time_active INTEGER, time_archived INTEGER)",
    )
    .unwrap();
    for (id, name, path, active, archived) in [
        ("first", Some("项目别名"), work.clone(), 4, None),
        ("duplicate", Some("旧名称"), work.join(""), 1, None),
        ("other", None, other.clone(), 2, None),
        ("removed", None, home.join("removed"), 6, None),
        ("archived", None, hidden, 9, Some(1)),
        ("relative", None, PathBuf::from("."), 8, None),
    ] {
        conn.execute(
            "INSERT INTO project VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![id, name, path.to_str(), active, archived],
        )
        .unwrap();
    }
    assert_eq!(
        opencode_projects(&db).unwrap(),
        [
            json!({"id":"opencode:first","name":"项目别名","cwd":work}),
            json!({"id":"opencode:other","name":"other","cwd":other}),
        ]
    );
    drop(conn);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn dsh_permissions_are_allowed_lasting_first() {
    let option = |id: &str, kind: &str| PermissionOption { option_id: id.into(), name: id.into(), kind: kind.into() };
    let options = [option("no", "reject_once"), option("once", "allow_once"), option("always", "allow_always")];
    assert_eq!(allow(&options), Some("always"));
    assert_eq!(allow(&options[..2]), Some("once"));
    assert_eq!(allow(&options[..1]), None);
}
