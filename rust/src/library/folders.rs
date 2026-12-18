//! Folders: `{id: name, parent, times}`, one row each in the `folders` table
//! of the file index (0.11.0+), or in `folders.json` next to the manifests
//! (`{"v": 1, "folders": {...}}`, the Python layout) for profiles not moved
//! yet. A folder in the trash hides everything under it. The whole tree is
//! kept in RAM (it is small); each change writes only the rows it touched.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use super::tables::{self, Persist};
use crate::error::{Error, Result};
use crate::util;

pub const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub name: String,
    pub parent: String,
    pub created_at: f64,
    pub updated_at: f64,
    pub trashed_at: Option<f64>,
}

impl Folder {
    fn from_value(f: &Value) -> Option<Folder> {
        let name = f.get("name")?.as_str()?.to_string();
        let parent = f.get("parent").and_then(|p| p.as_str()).filter(|p| util::is_id(p)).unwrap_or("").to_string();
        let trashed = util::as_f64(f.get("trashed_at")).filter(|t| *t != 0.0);
        Some(Folder {
            name,
            parent,
            created_at: util::as_f64(f.get("created_at")).unwrap_or(0.0),
            updated_at: util::as_f64(f.get("updated_at")).unwrap_or(0.0),
            trashed_at: trashed,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({"name": self.name, "parent": self.parent, "created_at": self.created_at,
               "updated_at": self.updated_at, "trashed_at": self.trashed_at})
    }
}

pub struct FolderStore {
    pub persist: Persist,
    data: Mutex<BTreeMap<String, Folder>>,
}

impl FolderStore {
    pub fn open(persist: &Persist) -> FolderStore {
        let path = match persist {
            Persist::Db(db) => {
                let data = db.with(tables::load_folders).unwrap_or_else(|e| {
                    crate::log_warn!("Could not read the folders: {e}");
                    BTreeMap::new()
                });
                return FolderStore { persist: persist.clone(), data: Mutex::new(data) };
            }
            Persist::Json(p) => p.as_path(),
        };
        let mut out = BTreeMap::new();
        if let Some(Value::Object(raw)) = util::read_json(path) {
            if let Some(Value::Object(fs)) = raw.get("folders") {
                for (id, f) in fs {
                    if util::is_id(id) {
                        if let Some(folder) = Folder::from_value(f) {
                            out.insert(id.clone(), folder);
                        }
                    }
                }
            }
        }
        FolderStore { persist: persist.clone(), data: Mutex::new(out) }
    }

    /// Save after a change to the folders named in `changed` (a missing one
    /// was removed). The database writes those rows in one transaction; the
    /// JSON file is rewritten whole.
    fn write<'a>(&self, data: &BTreeMap<String, Folder>, changed: impl IntoIterator<Item = &'a String>) -> Result<()> {
        match &self.persist {
            Persist::Db(db) => db.transaction(|tx| {
                for id in changed {
                    match data.get(id) {
                        Some(f) => tables::put_folder(tx, id, f)?,
                        None => tables::delete_folder(tx, id)?,
                    }
                }
                Ok(())
            }),
            Persist::Json(path) => {
                let folders: Map<String, Value> = data.iter().map(|(k, v)| (k.clone(), v.to_value())).collect();
                util::write_json_pretty(path, &json!({"v": 1, "folders": folders}), 1)
            }
        }
    }

    pub fn export(&self) -> BTreeMap<String, Folder> {
        self.data.lock().unwrap().clone()
    }

    pub fn export_value(&self) -> Value {
        let m: Map<String, Value> = self.export().iter().map(|(k, v)| (k.clone(), v.to_value())).collect();
        Value::Object(m)
    }

    pub fn get(&self, id: &str) -> Result<Folder> {
        self.data.lock().unwrap().get(id).cloned().ok_or_else(|| Error::UnknownFolder(id.into()))
    }

    pub fn exists(&self, id: &str) -> bool {
        self.data.lock().unwrap().contains_key(id)
    }

    fn chain_in(data: &BTreeMap<String, Folder>, id: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = id.to_string();
        while !cur.is_empty() && out.len() < MAX_DEPTH && !out.contains(&cur) {
            let Some(f) = data.get(&cur) else { break };
            out.push(cur.clone());
            cur = f.parent.clone();
        }
        out
    }

    /// Ids from `id` up to the top level (self first).
    pub fn chain(&self, id: &str) -> Vec<String> {
        Self::chain_in(&self.data.lock().unwrap(), id)
    }

    pub fn in_trash(&self, id: &str) -> bool {
        let data = self.data.lock().unwrap();
        Self::chain_in(&data, id).iter().any(|f| data[f].trashed_at.is_some())
    }

    /// Where a file with this folder id shows: the id, or "" if it's gone.
    pub fn resolve(&self, id: &str) -> String {
        if self.exists(id) {
            id.to_string()
        } else {
            String::new()
        }
    }

    pub fn path_of(&self, id: &str) -> String {
        let data = self.data.lock().unwrap();
        let chain = Self::chain_in(&data, id);
        chain.iter().rev().map(|f| data[f].name.as_str()).collect::<Vec<_>>().join("/")
    }

    /// The folder and every folder below it.
    pub fn descendants(&self, id: &str) -> HashSet<String> {
        let data = self.data.lock().unwrap();
        data.keys().filter(|f| Self::chain_in(&data, f).iter().any(|c| c == id)).cloned().collect()
    }

    fn check_parent(data: &BTreeMap<String, Folder>, parent: &str, moving: Option<&str>) -> Result<()> {
        if parent.is_empty() {
            return Ok(());
        }
        if !data.contains_key(parent) {
            return Err(Error::UnknownFolder(parent.into()));
        }
        let chain = Self::chain_in(data, parent);
        if chain.iter().any(|f| data[f].trashed_at.is_some()) {
            return Err(Error::Folder("That folder is in the trash".into()));
        }
        if let Some(m) = moving {
            if chain.iter().any(|c| c == m) {
                return Err(Error::Folder("A folder can't go inside itself".into()));
            }
        }
        if chain.len() >= MAX_DEPTH - 1 {
            return Err(Error::Folder("Folders are nested too deep".into()));
        }
        Ok(())
    }

    pub fn create(&self, name: &str, parent: &str) -> Result<String> {
        let mut data = self.data.lock().unwrap();
        Self::check_parent(&data, parent, None)?;
        let id = util::new_id();
        let now = util::now();
        data.insert(id.clone(), Folder { name: name.into(), parent: parent.into(), created_at: now, updated_at: now, trashed_at: None });
        if let Err(e) = self.write(&data, [&id]) {
            data.remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    pub fn update(&self, id: &str, name: Option<&str>, parent: Option<&str>) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        let cur_parent = data.get(id).ok_or_else(|| Error::UnknownFolder(id.into()))?.parent.clone();
        if let Some(p) = parent {
            if p != cur_parent {
                Self::check_parent(&data, p, Some(id))?;
            }
        }
        let f = data.get_mut(id).unwrap();
        if let Some(p) = parent {
            f.parent = p.to_string();
        }
        if let Some(n) = name {
            f.name = n.to_string();
        }
        f.updated_at = util::now();
        let id = id.to_string();
        self.write(&data, [&id])
    }

    pub fn set_trashed(&self, id: &str, trashed: bool) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        if !data.contains_key(id) {
            return Err(Error::UnknownFolder(id.into()));
        }
        let parent = data[id].parent.clone();
        let parent_gone = !parent.is_empty()
            && (!data.contains_key(&parent) || Self::chain_in(&data, &parent).iter().any(|f| data[f].trashed_at.is_some()));
        let f = data.get_mut(id).unwrap();
        f.trashed_at = if trashed { Some(util::now()) } else { None };
        if !trashed && parent_gone {
            f.parent = String::new(); // its old place is gone or still in the trash
        }
        f.updated_at = util::now();
        let id = id.to_string();
        self.write(&data, [&id])
    }

    pub fn remove(&self, ids: &HashSet<String>) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        for id in ids {
            data.remove(id);
        }
        self.write(&data, ids)
    }

    /// Add folders from a backup that this PC doesn't have yet.
    pub fn merge(&self, folders: &Value) -> usize {
        let mut added = Vec::new();
        let mut data = self.data.lock().unwrap();
        if let Value::Object(m) = folders {
            for (id, f) in m {
                if util::is_id(id) && !data.contains_key(id) {
                    if let Some(folder) = Folder::from_value(f) {
                        data.insert(id.clone(), folder);
                        added.push(id.clone());
                    }
                }
            }
        }
        if !added.is_empty() {
            if let Err(e) = self.write(&data, &added) {
                crate::log_warn!("Could not save restored folders: {e}");
            }
        }
        added.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_rules_with(p: Persist) {
        let s = FolderStore::open(&p);
        let a = s.create("A", "").unwrap();
        let b = s.create("B", &a).unwrap();
        assert_eq!(s.path_of(&b), "A/B");
        assert!(matches!(s.update(&a, None, Some(&b)), Err(Error::Folder(_))));
        s.set_trashed(&a, true).unwrap();
        assert!(s.in_trash(&b));
        assert!(s.create("C", &b).is_err());
        s.set_trashed(&a, false).unwrap();
        assert_eq!(s.descendants(&a).len(), 2);
        let again = FolderStore::open(&p);
        assert_eq!(again.export(), s.export());
        let gone: HashSet<String> = s.descendants(&a);
        s.remove(&gone).unwrap();
        assert!(FolderStore::open(&p).export().is_empty());
    }

    #[test]
    fn tree_rules() {
        let d = tempfile::tempdir().unwrap();
        tree_rules_with(Persist::Json(d.path().join("folders.json")));
        let db = std::sync::Arc::new(crate::index_db::IndexDb::open(&d.path().join("index.db")).unwrap());
        tree_rules_with(Persist::Db(db));
    }
}
