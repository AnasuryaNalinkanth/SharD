//! Collections of files: photo albums and music playlists (and any future
//! kind of list), `{id: name, files, times}`. An album only points at files.
//! Kept in the `collections` / `collection_files` tables of the file index
//! (0.11.0+, one `kind` per store), or in `albums.json` / `playlists.json`
//! for profiles not moved yet. Each change writes only the lists it touched.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use super::tables::{self, Persist};
use crate::error::{Error, Result};
use crate::util;

pub const MAX_ALBUMS: usize = 1000;
pub const MAX_ALBUM_FILES: usize = 20000;

#[derive(Clone, Debug, PartialEq)]
pub struct Album {
    pub name: String,
    pub files: Vec<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

fn dedupe(files: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    files.into_iter().filter(|f| seen.insert(f.clone())).collect()
}

impl Album {
    fn clean(a: &Value) -> Option<Album> {
        let name: String = a.get("name")?.as_str()?.chars().take(200).collect();
        let files = a
            .get("files")
            .and_then(|f| f.as_array())
            .map(|f| f.iter().filter_map(|x| x.as_str()).filter(|x| util::is_id(x)).map(|x| x.to_string()).collect::<Vec<_>>())
            .unwrap_or_default();
        let mut files = dedupe(files);
        files.truncate(MAX_ALBUM_FILES);
        Some(Album {
            name,
            files,
            created_at: util::as_f64(a.get("created_at")).unwrap_or(0.0),
            updated_at: util::as_f64(a.get("updated_at")).unwrap_or(0.0),
        })
    }

    pub fn to_value(&self) -> Value {
        json!({"name": self.name, "files": self.files, "created_at": self.created_at, "updated_at": self.updated_at})
    }
}

pub struct AlbumStore {
    pub persist: Persist,
    /// the `collections.kind` value (`tables::KIND_ALBUM`, `KIND_PLAYLIST`...)
    pub kind: &'static str,
    data: Mutex<BTreeMap<String, Album>>,
}

impl AlbumStore {
    pub fn open(persist: &Persist, kind: &'static str) -> AlbumStore {
        let path = match persist {
            Persist::Db(db) => {
                let data = db.with(|c| tables::load_collections(c, kind)).unwrap_or_else(|e| {
                    crate::log_warn!("Could not read the {kind} list: {e}");
                    BTreeMap::new()
                });
                return AlbumStore { persist: persist.clone(), kind, data: Mutex::new(data) };
            }
            Persist::Json(p) => p.as_path(),
        };
        let mut out = BTreeMap::new();
        if let Some(Value::Object(raw)) = util::read_json(path) {
            if let Some(Value::Object(m)) = raw.get("albums") {
                for (id, a) in m {
                    if let Some(al) = Album::clean(a).filter(|_| util::is_id(id)) {
                        out.insert(id.clone(), al);
                    }
                }
            }
        }
        AlbumStore { persist: persist.clone(), kind, data: Mutex::new(out) }
    }

    /// Save after a change to the lists named in `changed` (a missing one
    /// was deleted): those rows in one transaction, or the whole JSON file.
    fn write<'a>(&self, data: &BTreeMap<String, Album>, changed: impl IntoIterator<Item = &'a String>) -> Result<()> {
        match &self.persist {
            Persist::Db(db) => db.transaction(|tx| {
                for id in changed {
                    match data.get(id) {
                        Some(a) => tables::put_collection(tx, self.kind, id, a)?,
                        None => tables::delete_collection(tx, self.kind, id)?,
                    }
                }
                Ok(())
            }),
            Persist::Json(path) => {
                let m: Map<String, Value> = data.iter().map(|(k, v)| (k.clone(), v.to_value())).collect();
                util::write_json(path, &json!({"v": 1, "albums": m}))
            }
        }
    }

    pub fn export(&self) -> BTreeMap<String, Album> {
        self.data.lock().unwrap().clone()
    }

    pub fn export_value(&self) -> Value {
        Value::Object(self.export().iter().map(|(k, v)| (k.clone(), v.to_value())).collect())
    }

    pub fn get(&self, id: &str) -> Result<Album> {
        self.data.lock().unwrap().get(id).cloned().ok_or_else(|| Error::UnknownAlbum(id.into()))
    }

    fn add_in(a: &mut Album, files: &[String]) -> Result<usize> {
        let have: HashSet<&String> = a.files.iter().collect();
        let new: Vec<String> = dedupe(files.iter().cloned()).into_iter().filter(|f| util::is_id(f) && !have.contains(f)).collect();
        if a.files.len() + new.len() > MAX_ALBUM_FILES {
            return Err(Error::Invalid("That album is full".into()));
        }
        let n = new.len();
        a.files.extend(new);
        a.updated_at = util::now();
        Ok(n)
    }

    pub fn create(&self, name: &str, files: &[String]) -> Result<String> {
        let mut data = self.data.lock().unwrap();
        if data.len() >= MAX_ALBUMS {
            return Err(Error::Invalid("Too many albums".into()));
        }
        let id = util::new_id();
        let now = util::now();
        let mut a = Album { name: name.into(), files: vec![], created_at: now, updated_at: now };
        Self::add_in(&mut a, files)?;
        data.insert(id.clone(), a);
        if let Err(e) = self.write(&data, [&id]) {
            data.remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        let a = data.get_mut(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        a.name = name.into();
        a.updated_at = util::now();
        self.write(&data, [&id.to_string()])
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        data.remove(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        self.write(&data, [&id.to_string()])
    }

    pub fn add(&self, id: &str, files: &[String]) -> Result<usize> {
        let mut data = self.data.lock().unwrap();
        let a = data.get_mut(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        let n = Self::add_in(a, files)?;
        self.write(&data, [&id.to_string()])?;
        Ok(n)
    }

    pub fn remove(&self, id: &str, files: &[String]) -> Result<usize> {
        let mut data = self.data.lock().unwrap();
        let a = data.get_mut(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        let drop: HashSet<&String> = files.iter().collect();
        let before = a.files.len();
        a.files.retain(|f| !drop.contains(f));
        a.updated_at = util::now();
        let n = before - a.files.len();
        self.write(&data, [&id.to_string()])?;
        Ok(n)
    }

    /// Put the list in this order (playlists). Ids not already in it are ignored.
    pub fn reorder(&self, id: &str, files: &[String]) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        let a = data.get_mut(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        let have: HashSet<&String> = a.files.iter().collect();
        let mut next: Vec<String> = dedupe(files.iter().filter(|f| have.contains(f)).cloned());
        let listed: HashSet<String> = next.iter().cloned().collect();
        next.extend(a.files.iter().filter(|f| !listed.contains(*f)).cloned());
        a.files = next;
        a.updated_at = util::now();
        self.write(&data, [&id.to_string()])
    }

    /// A file got a new current copy (version history): albums follow it.
    pub fn replace_file(&self, old: &str, new: &str) -> bool {
        let mut data = self.data.lock().unwrap();
        let mut changed = Vec::new();
        for (id, a) in data.iter_mut() {
            if a.files.iter().any(|f| f == old) {
                a.files = dedupe(a.files.iter().map(|f| if f == old { new.to_string() } else { f.clone() }));
                changed.push(id.clone());
            }
        }
        self.write_quiet(&data, &changed)
    }

    pub fn forget_files(&self, gone: &HashSet<String>) -> bool {
        let mut data = self.data.lock().unwrap();
        let mut changed = Vec::new();
        for (id, a) in data.iter_mut() {
            let before = a.files.len();
            a.files.retain(|f| !gone.contains(f));
            if a.files.len() != before {
                changed.push(id.clone());
            }
        }
        self.write_quiet(&data, &changed)
    }

    pub fn merge(&self, albums: &Value) -> usize {
        let mut data = self.data.lock().unwrap();
        let mut added = Vec::new();
        if let Value::Object(m) = albums {
            for (id, a) in m {
                if util::is_id(id) && !data.contains_key(id) {
                    if let Some(al) = Album::clean(a) {
                        data.insert(id.clone(), al);
                        added.push(id.clone());
                    }
                }
            }
        }
        self.write_quiet(&data, &added);
        added.len()
    }

    /// Save a background change (logged, not returned). True if anything changed.
    fn write_quiet(&self, data: &BTreeMap<String, Album>, changed: &[String]) -> bool {
        if changed.is_empty() {
            return false;
        }
        if let Err(e) = self.write(data, changed) {
            crate::log_warn!("Could not save the {} list: {e}", self.kind);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists_with(p: Persist) {
        let id = |n: u8| format!("{n:032x}");
        let s = AlbumStore::open(&p, tables::KIND_PLAYLIST);
        let a = s.create("Mix", &[id(1), id(2), id(1)]).unwrap();
        s.add(&a, &[id(3)]).unwrap();
        s.reorder(&a, &[id(3), id(1)]).unwrap();
        assert!(s.replace_file(&id(2), &id(4)));
        let b = s.create("Other", &[id(4)]).unwrap();
        assert!(s.forget_files(&HashSet::from([id(4)])));
        s.rename(&b, "Renamed").unwrap();
        let again = AlbumStore::open(&p, tables::KIND_PLAYLIST);
        assert_eq!(again.export(), s.export());
        assert_eq!(again.get(&a).unwrap().files, vec![id(3), id(1)]);
        assert_eq!(again.get(&b).unwrap().name, "Renamed");
        s.delete(&a).unwrap();
        assert_eq!(AlbumStore::open(&p, tables::KIND_PLAYLIST).export().len(), 1);
        if matches!(p, Persist::Db(_)) {
            assert!(AlbumStore::open(&p, tables::KIND_ALBUM).export().is_empty(), "kinds are kept apart");
        }
    }

    #[test]
    fn lists_keep_order_and_changes() {
        let d = tempfile::tempdir().unwrap();
        lists_with(Persist::Json(d.path().join("playlists.json")));
        let db = std::sync::Arc::new(crate::index_db::IndexDb::open(&d.path().join("index.db")).unwrap());
        lists_with(Persist::Db(db));
    }
}
