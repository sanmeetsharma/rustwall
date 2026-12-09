use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy)]
struct PkgEntry {
    offset: u64,
    length: usize,
}

pub struct PkgArchive {
    reader: BufReader<File>,
    entries: HashMap<String, PkgEntry>,
}

impl PkgArchive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("Failed to open {}: {}", path.display(), e))?;
        let mut reader = BufReader::new(file);

        let ver_len = read_u32_le(&mut reader)? as usize;
        if ver_len > 64 {
            return Err("Invalid PKG header version length".into());
        }
        let mut ver_buf = vec![0u8; ver_len];
        reader
            .read_exact(&mut ver_buf)
            .map_err(|e| format!("PKG version read failed: {}", e))?;
        let ver = String::from_utf8_lossy(&ver_buf);
        if !ver.starts_with("PKGV") {
            return Err(format!("Unsupported PKG magic: {}", ver));
        }

        let count = read_u32_le(&mut reader)? as usize;
        if count > 100_000 {
            return Err(format!("Suspicious PKG file count: {}", count));
        }

        let mut raw_entries = Vec::with_capacity(count);
        for _ in 0..count {
            let name_len = read_u32_le(&mut reader)? as usize;
            if name_len > 4096 {
                return Err("Invalid PKG entry name length".into());
            }
            let mut name_buf = vec![0u8; name_len];
            reader
                .read_exact(&mut name_buf)
                .map_err(|e| format!("PKG name read failed: {}", e))?;
            let name = String::from_utf8_lossy(&name_buf)
                .replace('\\', "/")
                .to_ascii_lowercase();
            let offset = read_u32_le(&mut reader)? as u64;
            let length = read_u32_le(&mut reader)? as usize;
            raw_entries.push((name, offset, length));
        }

        let data_start = reader
            .stream_position()
            .map_err(|e| format!("PKG stream_position failed: {}", e))?;

        let mut entries = HashMap::with_capacity(count);
        for (name, rel_off, length) in raw_entries {
            entries.insert(
                name,
                PkgEntry {
                    offset: data_start + rel_off,
                    length,
                },
            );
        }

        Ok(Self { reader, entries })
    }

    pub fn read_bytes(&mut self, rel_path: &str) -> Option<Vec<u8>> {
        let key = rel_path.trim_start_matches('/').replace('\\', "/").to_ascii_lowercase();
        let entry = *self.entries.get(&key)?;
        if self.reader.seek(SeekFrom::Start(entry.offset)).is_err() {
            return None;
        }
        let mut buf = vec![0u8; entry.length];
        if self.reader.read_exact(&mut buf).is_err() {
            return None;
        }
        Some(buf)
    }
}

pub struct SceneVfs {
    root_dir: PathBuf,
    pkg: Option<PkgArchive>,
}

impl SceneVfs {
    pub fn open(root_dir: &Path) -> Result<Self, String> {
        let pkg_path = root_dir.join("scene.pkg");
        let pkg = if pkg_path.is_file() {
            Some(PkgArchive::open(&pkg_path)?)
        } else {
            None
        };
        Ok(Self {
            root_dir: root_dir.to_path_buf(),
            pkg,
        })
    }

    pub fn read_bytes(&mut self, rel_path: &str) -> Option<Vec<u8>> {
        let clean = rel_path.trim_start_matches('/').replace('\\', "/");
        let disk_path = self.root_dir.join(&clean);
        if disk_path.is_file() {
            if let Ok(bytes) = fs::read(&disk_path) {
                return Some(bytes);
            }
        }
        self.pkg.as_mut().and_then(|p| p.read_bytes(&clean))
    }

    pub fn read_text(&mut self, rel_path: &str) -> Option<String> {
        let bytes = self.read_bytes(rel_path)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("Unexpected EOF reading u32: {}", e))?;
    Ok(u32::from_le_bytes(b))
}
