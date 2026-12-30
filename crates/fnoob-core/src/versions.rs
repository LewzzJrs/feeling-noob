use crate::fsutil::write_atomic;
use crate::io::{ProjectError, civil_time, from_json, validate};
use crate::model::Project;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const VERSIONS_DIR: &str = "versions";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    pub file: String,
    pub name: String,
    pub created: SystemTime,
}

#[derive(Default)]
pub struct VersionList {
    pub versions: Vec<VersionInfo>,
    pub unreadable: Vec<String>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
    created: u64,
}

#[derive(Serialize)]
struct Stored<'a> {
    name: &'a str,
    created: u64,
    project: &'a Project,
}

fn path_of(dir: &Path, file: &str) -> PathBuf {
    dir.join(VERSIONS_DIR).join(file)
}

fn clean_name(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        "Untitled version".to_owned()
    } else {
        name.to_owned()
    }
}

fn read_value(dir: &Path, file: &str) -> Result<Value, ProjectError> {
    Ok(serde_json::from_slice(&std::fs::read(path_of(dir, file))?)?)
}

pub fn save_version(dir: &Path, project: &Project, name: &str) -> Result<String, ProjectError> {
    validate(project).map_err(ProjectError::Invalid)?;
    let now = SystemTime::now();
    let stamp = civil_time(now);
    let mut file = format!("version-{stamp}.json");
    let mut n = 1;
    while path_of(dir, &file).exists() {
        file = format!("version-{stamp}-{n:03}.json");
        n += 1;
    }
    let bytes = serde_json::to_vec_pretty(&Stored {
        name: &clean_name(name),
        created: now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        project,
    })?;
    write_atomic(&path_of(dir, &file), &bytes)?;
    Ok(file)
}

pub fn list_versions(dir: &Path) -> Result<VersionList, ProjectError> {
    let mut list = VersionList::default();
    let entries = match std::fs::read_dir(dir.join(VERSIONS_DIR)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(list),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(file) = path.file_name().and_then(|n| n.to_str()) else {
            list.unreadable.push(path.display().to_string());
            continue;
        };
        let header = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Header>(&bytes).ok());
        match header {
            Some(header) => list.versions.push(VersionInfo {
                file: file.to_owned(),
                name: header.name,
                created: UNIX_EPOCH
                    .checked_add(Duration::from_secs(header.created))
                    .unwrap_or(UNIX_EPOCH),
            }),
            None => list.unreadable.push(file.to_owned()),
        }
    }
    list.versions
        .sort_by(|a, b| (b.created, &b.file).cmp(&(a.created, &a.file)));
    list.unreadable.sort();
    Ok(list)
}

pub fn load_version(dir: &Path, file: &str) -> Result<Project, ProjectError> {
    let mut value = read_value(dir, file)?;
    let project = value
        .get_mut("project")
        .map(Value::take)
        .ok_or_else(|| ProjectError::Invalid("the version holds no project".into()))?;
    from_json(&serde_json::to_vec(&project)?)
}

pub fn rename_version(dir: &Path, file: &str, name: &str) -> Result<(), ProjectError> {
    let mut value = read_value(dir, file)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| ProjectError::Invalid("the version file is damaged".into()))?;
    object.insert("name".into(), Value::String(clean_name(name)));
    write_atomic(&path_of(dir, file), &serde_json::to_vec_pretty(&value)?)?;
    Ok(())
}

pub fn delete_version(dir: &Path, file: &str) -> Result<(), ProjectError> {
    std::fs::remove_file(path_of(dir, file))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::add_track;
    use crate::model::TrackKind;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fnoob-versions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn versions_are_saved_listed_renamed_and_deleted() {
        let dir = scratch("cycle");
        assert!(list_versions(&dir).unwrap().versions.is_empty());
        let mut project = Project::new("Song", 48_000);
        project.master.volume_db = -7.3;
        let first = save_version(&dir, &project, " Rough mix ").unwrap();
        let before = project.clone();
        add_track(&mut project, TrackKind::Audio);
        let second = save_version(&dir, &project, "").unwrap();
        assert_ne!(first, second);

        let list = list_versions(&dir).unwrap();
        let mut names: Vec<_> = list.versions.iter().map(|v| v.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Rough mix", "Untitled version"]);
        assert_eq!(load_version(&dir, &first).unwrap(), before);
        assert_eq!(load_version(&dir, &second).unwrap(), project);

        rename_version(&dir, &first, "Mix é 1").unwrap();
        assert_eq!(load_version(&dir, &first).unwrap(), before);
        delete_version(&dir, &second).unwrap();
        let list = list_versions(&dir).unwrap();
        assert_eq!(list.versions.len(), 1);
        assert_eq!(list.versions[0].name, "Mix é 1");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_versions_are_reported_and_not_loaded() {
        let dir = scratch("damaged");
        std::fs::create_dir_all(dir.join(VERSIONS_DIR)).unwrap();
        std::fs::write(path_of(&dir, "a.json"), b"{").unwrap();
        std::fs::write(path_of(&dir, "b.json"), br#"{"name":"x","created":1}"#).unwrap();
        std::fs::write(path_of(&dir, "notes.txt"), b"hi").unwrap();
        let list = list_versions(&dir).unwrap();
        assert_eq!(list.unreadable, ["a.json"]);
        assert_eq!(list.versions.len(), 1);
        assert!(load_version(&dir, "a.json").is_err());
        assert!(load_version(&dir, "b.json").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
