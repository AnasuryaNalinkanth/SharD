//! Folders: `{id: name, parent, times}` in `folders.json` next to the
//! manifests (`{"v": 1, "folders": {...}}`, the Python layout). A folder in
//! the trash hides everything under it.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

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
    pub path: PathBuf,
    data: Mutex<BTreeMap<String, Folder>>,
}

impl FolderStore {
    pub fn open(path: &Path) -> FolderStore {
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
        FolderStore { path: path.to_path_buf(), data: Mutex::new(out) }
    }

    fn write(&self, data: &BTreeMap<String, Folder>) -> Result<()> {
        let folders: Map<String, Value> = data.iter().map(|(k, v)| (k.clone(), v.to_value())).collect();
        util::write_json_pretty(&self.path, &json!({"v": 1, "folders": folders}), 1)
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
        self.write(&data)?;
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
        self.write(&data)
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
        self.write(&data)
    }

    pub fn remove(&self, ids: &HashSet<String>) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        for id in ids {
            data.remove(id);
        }
        self.write(&data)
    }

    /// Add folders from a backup that this PC doesn't have yet.
    pub fn merge(&self, folders: &Value) -> usize {
        let mut added = 0;
        let mut data = self.data.lock().unwrap();
        if let Value::Object(m) = folders {
            for (id, f) in m {
                if util::is_id(id) && !data.contains_key(id) {
                    if let Some(folder) = Folder::from_value(f) {
                        data.insert(id.clone(), folder);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_rules() {
        let d = tempfile::tempdir().unwrap();
        let s = FolderStore::open(&d.path().join("folders.json"));
        let a = s.create("A", "").unwrap();
        let b = s.create("B", &a).unwrap();
        assert_eq!(s.path_of(&b), "A/B");
        assert!(matches!(s.update(&a, None, Some(&b)), Err(Error::Folder(_))));
        s.set_trashed(&a, true).unwrap();
        assert!(s.in_trash(&b));
        assert!(s.create("C", &b).is_err());
        s.set_trashed(&a, false).unwrap();
        assert_eq!(s.descendants(&a).len(), 2);
        let again = FolderStore::open(&d.path().join("folders.json"));
        assert_eq!(again.export(), s.export());
    }
}
