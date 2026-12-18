//! The 0.11.0 move of folders, albums, playlists, recents and backup
//! references into the file index, seen from the library: a profile made by
//! 0.10.0 (files in index.db schema 1, side tables in JSON files) opens with
//! everything where it was. Plus listings answered by queries.

mod common;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use common::*;
use serde_json::{json, Value};
use shard::library::albums::AlbumStore;
use shard::library::folders::FolderStore;
use shard::library::tables::{self, Persist, SIDE_FILES, SIDE_SUFFIX};
use shard::library::{Library, Search};

fn listing(lib: &Library) -> Value {
    let ids = |v: Vec<shard::library::FileInfo>| v.into_iter().map(|f| json!([f.id, f.path, f.versions, f.trashed_at.is_some()])).collect::<Vec<_>>();
    let mut recents: Vec<Value> = lib.recent(50).into_iter().map(|r| json!([r["id"], r["recent_reason"]])).collect();
    recents.sort_by_key(|v| v.to_string());
    json!({
        "all": ids(lib.list()),
        "trash": ids(lib.search(&Search { trash: true, ..Default::default() }).unwrap()),
        "starred": ids(lib.search(&Search { starred: true, ..Default::default() }).unwrap()),
        "folders": lib.folders.export_value(),
        "albums": lib.album_list(),
        "playlists": lib.playlists.export_value(),
        "recents": recents,
    })
}

/// Turn a 0.11 profile back into what 0.10.0 left on disk: side tables as
/// JSON files, index.db at schema 1 without the new tables.
fn make_it_0_10(lib: Arc<Library>, base: &Path, db_path: &Path) {
    FolderStore::open(&Persist::Json(base.join("folders.json"))).merge(&lib.folders.export_value());
    AlbumStore::open(&Persist::Json(base.join("albums.json")), tables::KIND_ALBUM).merge(&lib.albums.export_value());
    AlbumStore::open(&Persist::Json(base.join("playlists.json")), tables::KIND_PLAYLIST).merge(&lib.playlists.export_value());
    let recents: serde_json::Map<String, Value> = lib.recents.load().into_iter().map(|(k, v)| (k, json!(v))).collect();
    std::fs::write(base.join("recents.json"), serde_json::to_vec(&recents).unwrap()).unwrap();
    std::fs::write(base.join("catalog_refs.json"), br#"{"__folders__": "1:2"}"#).unwrap();
    std::fs::write(base.join("catalog_refs.dirty.json"), br#"["__albums__"]"#).unwrap();
    drop(lib);
    let c = rusqlite::Connection::open(db_path).unwrap();
    c.execute_batch(
        "DROP TABLE folders; DROP TABLE collection_files; DROP TABLE collections; DROP TABLE recents; DROP TABLE backup_refs;
         UPDATE meta SET value = '1' WHERE key = 'schema_version';",
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_0_10_profile_moves_its_side_tables_and_looks_the_same() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path();
    let lib = local_library(base);
    let a = lib.add(&write(base, "a.txt", &data(1500, 1)), "a.txt", "").await.unwrap();
    let folder = lib.create_folder("Trips", "").await.unwrap()["id"].as_str().unwrap().to_string();
    let inner = lib.create_folder("Beach", &folder).await.unwrap()["id"].as_str().unwrap().to_string();
    let b = lib.add(&write(base, "b.png", &png(8, 8)), "b.png", &inner).await.unwrap();
    let c = lib.add(&write(base, "c.txt", &data(300, 3)), "c.txt", &folder).await.unwrap();
    let a2 = lib.add(&write(base, "a.txt", &data(1600, 4)), "a.txt", "").await.unwrap(); // a becomes a version of a2
    lib.set_starred(&b.id, true).await.unwrap();
    lib.trash(&c.id).await.unwrap();
    lib.create_album("Summer", &[b.id.clone(), a2.id.clone()]).await.unwrap();
    lib.playlists.create("Mix", &[a2.id.clone(), b.id.clone()]).unwrap();
    lib.mark_opened(&b.id).unwrap();
    assert_eq!(lib.versions(&a2.id).len(), 1);
    assert_eq!(lib.versions(&a2.id)[0].id, a.id);
    let before = listing(&lib);
    assert_eq!(before["all"].as_array().unwrap().len(), 2);
    assert_eq!(before["trash"].as_array().unwrap().len(), 1);

    let db_path = base.join("m.index.db");
    make_it_0_10(lib, base, &db_path);

    // first start of 0.11: everything moves in and nothing changes
    let lib = local_library(base);
    assert!(matches!(lib.side, Persist::Db(_)));
    assert_eq!(listing(&lib), before);
    for n in SIDE_FILES {
        assert!(!base.join(n).exists(), "{n} moved");
        assert!(base.join(format!("{n}{SIDE_SUFFIX}")).exists(), "{n} kept as a backup");
    }
    let refs = lib.store().db().unwrap().with(|c| Ok((tables::load_refs(c)?, tables::load_dirty(c)?))).unwrap();
    assert_eq!(refs.0.get("__folders__"), Some(&json!("1:2")));
    assert!(refs.1.contains("__albums__"));

    // changes after the move land in the database and survive a restart
    lib.rename_album(lib.album_list()[0]["id"].as_str().unwrap(), "Winter").await.unwrap();
    lib.trash_folder(&inner).await.unwrap();
    let after = listing(&lib);
    drop(lib);
    let lib = local_library(base);
    assert_eq!(listing(&lib), after);
    assert_eq!(lib.album_list()[0]["name"], "Winter");
    assert!(lib.list().iter().all(|f| f.id != b.id), "a file in a trashed folder is hidden");

    // emptying the trash and deleting clean up albums and playlists too
    lib.empty_trash().await.unwrap();
    assert!(lib.store().get(&b.id).is_err() && lib.store().get(&c.id).is_err());
    assert!(lib.playlists.export().values().all(|p| !p.files.contains(&b.id)));
    lib.delete(&a2.id).await.unwrap();
    assert!(lib.store().get(&a.id).is_err(), "versions go with the file");
    assert!(lib.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_schema_is_refused_with_a_clear_message() {
    let d = tempfile::tempdir().unwrap();
    let lib = local_library(d.path());
    drop(lib);
    let c = rusqlite::Connection::open(d.path().join("m.index.db")).unwrap();
    c.execute("UPDATE meta SET value = '99' WHERE key = 'schema_version'", []).unwrap();
    drop(c);
    let e = shard::manifest::ManifestStore::open(&d.path().join("m")).err().unwrap();
    assert!(e.to_string().contains("newer SharD"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn listings_come_from_queries_at_a_few_thousand_files() {
    use shard::manifest::{ChunkEntry, FileFilter, Manifest};
    let d = tempfile::tempdir().unwrap();
    let lib = local_library(d.path());
    let folders: Vec<String> = (0..20).map(|i| lib.folders.create(&format!("F{i}"), "").unwrap()).collect();
    let n = 5000;
    let mut items = Vec::new();
    for i in 0..n {
        let mut m = Manifest::new(format!("file {i}.jpg"), 10, "0".repeat(64), 10, "local".into());
        m.chunks = vec![ChunkEntry { sequence: 0, offset: 0, length: 10, sha256: "1".repeat(64), storage_ref: format!("r{i}") }];
        m.folder_id = if i % 3 == 0 { String::new() } else { folders[i % 20].clone() };
        m.starred = i % 7 == 0;
        m.trashed_at = (i % 11 == 0).then_some(1.0);
        items.push((format!("{i:032x}"), m, 1000.0 + i as f64));
    }
    // every 50th file gets two older versions
    let mut versions = Vec::new();
    for (id, m, t) in items.iter().step_by(50) {
        for v in 0..2u32 {
            let mut o = m.clone();
            o.version_of = id.clone();
            o.trashed_at = None;
            o.starred = false;
            versions.push((format!("{:032x}", 1_000_000 + versions.len() as u64), o, t - 1.0 - v as f64));
        }
    }
    let t0 = std::time::Instant::now();
    lib.store().save_many(&items).unwrap();
    lib.store().save_many(&versions).unwrap();
    let insert = t0.elapsed();

    let t0 = std::time::Instant::now();
    let all = lib.list();
    let list_ms = t0.elapsed();
    let expect = items.iter().filter(|(_, m, _)| m.trashed_at.is_none()).count();
    assert_eq!(all.len(), expect);
    assert_eq!(all.iter().filter(|f| f.versions == 2).count(), items.iter().step_by(50).filter(|(_, m, _)| m.trashed_at.is_none()).count());

    let t0 = std::time::Instant::now();
    let in_f = lib.search(&Search { folder: Some(folders[1].clone()), ..Default::default() }).unwrap();
    let folder_ms = t0.elapsed();
    assert_eq!(in_f.len(), items.iter().filter(|(_, m, _)| m.folder_id == folders[1] && m.trashed_at.is_none()).count());
    let top = lib.search(&Search { folder: Some(String::new()), ..Default::default() }).unwrap();
    assert_eq!(top.len(), items.iter().filter(|(_, m, _)| m.folder_id.is_empty() && m.trashed_at.is_none()).count());
    let trash = lib.search(&Search { trash: true, ..Default::default() }).unwrap();
    assert_eq!(trash.len(), items.iter().filter(|(_, m, _)| m.trashed_at.is_some()).count());
    let starred = lib.search(&Search { starred: true, ..Default::default() }).unwrap();
    assert_eq!(starred.len(), items.iter().filter(|(_, m, _)| m.starred && m.trashed_at.is_none()).count());
    let t0 = std::time::Instant::now();
    let v = lib.versions(&items[50].0);
    let versions_ms = t0.elapsed();
    assert_eq!(v.len(), 2);

    // the query and the in-RAM test (JSON fallback) agree on every filter
    let everything = lib.store().items();
    let filters = [
        FileFilter::default(),
        FileFilter::current(),
        FileFilter::versions_of(&items[100].0),
        FileFilter { trashed: true, starred: true, ..Default::default() },
        FileFilter { current: true, folders: Some(vec![String::new(), folders[3].clone()]), ..Default::default() },
        FileFilter { encrypted: true, ..Default::default() },
    ];
    for f in filters {
        let by_query: HashSet<String> = lib.store().select(&f).into_iter().map(|(id, _)| id).collect();
        let by_ram: HashSet<String> = everything.iter().filter(|(_, s)| f.matches(&s.manifest)).map(|(id, _)| id.clone()).collect();
        assert_eq!(by_query, by_ram, "{f:?}");
    }
    eprintln!(
        "{} files: insert {insert:?}, list {list_ms:?}, one folder {folder_ms:?}, versions of one {versions_ms:?}",
        items.len() + versions.len()
    );
}
