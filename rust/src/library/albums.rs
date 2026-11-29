//! Photo albums: `{id: name, files, times}` in `albums.json`. An album only
//! points at files.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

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
    pub path: PathBuf,
    data: Mutex<BTreeMap<String, Album>>,
}

impl AlbumStore {
    pub fn open(path: &Path) -> AlbumStore {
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
        AlbumStore { path: path.to_path_buf(), data: Mutex::new(out) }
    }

    fn write(&self, data: &BTreeMap<String, Album>) -> Result<()> {
        let m: Map<String, Value> = data.iter().map(|(k, v)| (k.clone(), v.to_value())).collect();
        util::write_json(&self.path, &json!({"v": 1, "albums": m}))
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
        self.write(&data)?;
        Ok(id)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        let a = data.get_mut(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        a.name = name.into();
        a.updated_at = util::now();
        self.write(&data)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        data.remove(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        self.write(&data)
    }

    pub fn add(&self, id: &str, files: &[String]) -> Result<usize> {
        let mut data = self.data.lock().unwrap();
        let a = data.get_mut(id).ok_or_else(|| Error::UnknownAlbum(id.into()))?;
        let n = Self::add_in(a, files)?;
        self.write(&data)?;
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
        self.write(&data)?;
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
        self.write(&data)
    }

    /// A file got a new current copy (version history): albums follow it.
    pub fn replace_file(&self, old: &str, new: &str) -> bool {
        let mut data = self.data.lock().unwrap();
        let mut changed = false;
        for a in data.values_mut() {
            if a.files.iter().any(|f| f == old) {
                a.files = dedupe(a.files.iter().map(|f| if f == old { new.to_string() } else { f.clone() }));
                changed = true;
            }
        }
        if changed {
            let _ = self.write(&data);
        }
        changed
    }

    pub fn forget_files(&self, gone: &HashSet<String>) -> bool {
        let mut data = self.data.lock().unwrap();
        let mut changed = false;
        for a in data.values_mut() {
            let before = a.files.len();
            a.files.retain(|f| !gone.contains(f));
            changed |= a.files.len() != before;
        }
        if changed {
            let _ = self.write(&data);
        }
        changed
    }

    pub fn merge(&self, albums: &Value) -> usize {
        let mut data = self.data.lock().unwrap();
        let mut added = 0;
        if let Value::Object(m) = albums {
            for (id, a) in m {
                if util::is_id(id) && !data.contains_key(id) {
                    if let Some(al) = Album::clean(a) {
                        data.insert(id.clone(), al);
                        added += 1;
                    }
                }
            }
        }
        if added > 0 {
            let _ = self.write(&data);
        }
        added
    }
}
