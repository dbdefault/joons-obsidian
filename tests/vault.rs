use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn path_contract_registered_vault_is_not_process_relative() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("real");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.md"), "registered").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_joons-obsidian"))
        .arg("serve")
        .current_dir(tmp.path())
        .env("JOONS_OBSIDIAN_VAULTS", json!({"repo":root}).to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    assert!(lines.next().unwrap().unwrap().contains("serverInfo"));
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for (id, vault) in [(2, "repo"), (3, "./repo"), (4, "real"), (5, "../repo")] {
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"notes.read","arguments":{"vault":vault,"path":"a.md"}}})).unwrap();
        let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        if id < 4 {
            assert_eq!(
                reply["result"]["structuredContent"]["content"], "registered",
                "{reply}"
            );
        } else {
            assert!(reply["error"].is_object(), "{reply}");
        }
    }
    let wiki = tmp.path().join("dedicated");
    std::fs::create_dir(&wiki).unwrap();
    for (id, vault) in [(6, json!("repo")), (7, json!(wiki)), (8, json!(wiki))] {
        writeln!(input,"{}",json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"wiki.write","arguments":{"vault":vault,"path":"wiki/sources/test.md","content":"# Sample"}}})).unwrap();
        let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        match id {
            6 => assert!(reply.to_string().contains("WIKI_ROOT_REQUIRED")),
            7 => assert_eq!(
                reply["result"]["structuredContent"]["absolute_path"],
                json!(wiki.join("wiki/sources/test.md"))
            ),
            _ => assert!(reply.to_string().contains("FILE_ALREADY_EXISTS")),
        }
        assert!(!root.join("wiki").exists());
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn wiki_write_missing_arguments_identify_required_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_joons-obsidian"))
        .arg("serve")
        .current_dir(tmp.path())
        .env_remove("JOONS_OBSIDIAN_DEFAULT_VAULT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    assert!(lines.next().unwrap().unwrap().contains("serverInfo"));
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for (id, arguments, missing) in [
        (2, json!({}), json!(["vault", "path", "content"])),
        (
            3,
            json!({"path":"page.md","content":"# Page"}),
            json!(["vault"]),
        ),
        (
            4,
            json!({"vault":"wiki","content":"# Page"}),
            json!(["path"]),
        ),
    ] {
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"wiki.write","arguments":arguments}})).unwrap();
        let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        let data = &reply["error"]["data"];
        assert_eq!(data["error_code"], "INVALID_ARGUMENTS", "{reply}");
        assert_eq!(data["field"], missing[0], "{reply}");
        assert_eq!(data["missing_fields"], missing, "{reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("INVALID_ARGUMENTS"), "{reply}");
        for field in missing.as_array().unwrap() {
            assert!(message.contains(field.as_str().unwrap()), "{reply}");
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[tokio::test]
async fn search_cursor_preserves_utf8_and_line_boundaries() {
    use joons_obsidian::tools::search_page;
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().to_str().unwrap();
    std::fs::write(tmp.path().join("한 中.md"), "test 한中文\n".repeat(16000)).unwrap();
    let mut lines = std::collections::HashSet::new();
    let mut offset = 0;
    let mut pages = 0;
    loop {
        let page = search_page("test", vault, false, offset).await.unwrap();
        pages += 1;
        let stdout = page["stdout"].as_str().unwrap();
        assert!(stdout.len() <= 32_768);
        for line in stdout.lines() {
            assert!(line.ends_with("test 한中文") && lines.insert(line.to_string()));
        }
        let Some(next) = page["next_offset"].as_str() else {
            break;
        };
        let next = next.parse().unwrap();
        assert!(next > offset);
        offset = next;
    }
    assert!(pages > 1);
    assert!(offset > 0);
    assert_eq!(lines.len(), 16000);
    assert!(search_page("test", vault, false, 1).await.is_err());
}

#[tokio::test]
async fn folder_restricts_search_and_preserves_vault_paths() {
    use joons_obsidian::tools::search_folder;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let v = root.to_str().unwrap();
    let folder = root.join("한 中");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("one.md"), "needle").unwrap();
    std::fs::write(root.join("outside.md"), "needle").unwrap();
    let r = search_folder("needle", v, false, 0, Some("한 中"))
        .await
        .unwrap();
    assert_eq!(r["matches"].as_array().unwrap().len(), 1);
    assert_eq!(
        r["matches"][0]["absolute_path"],
        json!(folder.join("one.md"))
    );
    assert_eq!(
        r["matches"][0]["relative_path"],
        json!(std::path::Path::new("한 中").join("one.md"))
    );
    for bad in ["", "../", "outside.md", "missing", v] {
        assert!(
            search_folder("needle", v, false, 0, Some(bad))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn search_preview_reports_replaced_bytes_but_accepts_literal_replacement_text() {
    use joons_obsidian::tools::search_page;
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().to_str().unwrap();
    let path = tmp.path().join("input.md");
    std::fs::write(&path, b"needle-\xff\xfc\n").unwrap();
    let page = search_page("needle", vault, false, 0).await.unwrap();
    assert!(page["stdout"].as_str().unwrap().contains("needle-��"));
    assert_eq!(page["truncated"], false);
    assert_eq!(page["encoding_lossy"], true);
    assert!(page["warning"].as_str().unwrap().contains("notes.read"));

    std::fs::write(&path, "needle-��\n").unwrap();
    let clean = search_page("needle", vault, false, 0).await.unwrap();
    assert_eq!(clean["stdout"], page["stdout"]);
    assert!(clean.get("encoding_lossy").is_none());
    assert!(clean.get("warning").is_none());
}

#[tokio::test]
async fn search_preview_tracks_loss_per_page_and_preserves_raw_cursor() {
    use joons_obsidian::tools::search_page;
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().to_str().unwrap();
    let path = tmp.path().join("pages.md");
    let mut contents = vec![b'x'; 16_000];
    contents.extend_from_slice(b"\xff\n");
    contents.extend(vec![b'x'; 32_000]);
    contents.push(b'\n');
    std::fs::write(&path, contents).unwrap();
    let page = search_page("x", vault, false, 0).await.unwrap();
    let next = page["next_offset"]
        .as_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert_eq!(page["truncated"], true);
    assert_eq!(page["encoding_lossy"], true);
    assert!(next <= 32_768);
    // The replacement character takes three UTF-8 bytes in place of one.
    assert_eq!(page["stdout"].as_str().unwrap().len() as u64, next + 2);
    let last = search_page("x", vault, false, next).await.unwrap();
    assert!(last["stdout"].as_str().unwrap().contains(":2:xxx"));
    assert_eq!(last["truncated"], false);
    assert!(last.get("next_offset").is_none());
    assert!(last.get("encoding_lossy").is_none());
    assert!(last.get("warning").is_none());
}
