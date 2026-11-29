//! Persistent memory files (port of `memory.ts`).
//!
//! Two shared markdown files (MEMORY.md, USER.md) in the app user-data dir.
//! Writes are atomic and the file kind is restricted to block path traversal.

use serde_json::{json, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::util::{file_exists, file_mtime_ms, path_join, read_file_sync, write_file_atomic};

pub const MEMORY_FILES: [&str; 2] = ["MEMORY.md", "USER.md"];
pub const MAX_MEMORY_FILE_BYTES: usize = 200_000;

fn template(kind: &str) -> &'static str {
    match kind {
        "MEMORY.md" => {
            "# MEMORY\n\nGhi chú dự án, quy ước và quy trình mà NEXUS nên nhớ giữa các phiên.\nMỗi dòng là một sự thật ngắn gọn; agent đọc tệp này khi bắt đầu mỗi task.\n"
        }
        _ => {
            "# USER\n\nThông tin về người dùng: ngôn ngữ ưa thích, vai trò, cách làm việc.\nChỉ lưu thông tin người dùng thật, không lưu bí mật hay khoá API.\n"
        }
    }
}

pub fn is_memory_file_kind(value: &str) -> bool {
    MEMORY_FILES.contains(&value)
}

fn require_kind(value: &str) -> CoreResult<&'static str> {
    if is_memory_file_kind(value) {
        Ok(match value {
            "MEMORY.md" => "MEMORY.md",
            _ => "USER.md",
        })
    } else {
        Err(NexusError::new(
            codes::E_VALIDATION,
            "Memory file must be MEMORY.md or USER.md",
        ))
    }
}

pub struct MemoryManager {
    user_data_dir: String,
}

impl MemoryManager {
    pub fn new(user_data_dir: &str) -> Self {
        Self {
            user_data_dir: user_data_dir.to_string(),
        }
    }

    fn path_for(&self, kind: &str) -> CoreResult<String> {
        Ok(path_join(&self.user_data_dir, require_kind(kind)?))
    }

    pub fn read(&self, kind: &str) -> CoreResult<Value> {
        let file = require_kind(kind)?;
        let path = self.path_for(file)?;
        if !file_exists(&path) {
            write_file_atomic(&path, template(file));
        }
        let content = read_file_sync(&path, MAX_MEMORY_FILE_BYTES);
        let updated_at = if file_exists(&path) {
            let ms = file_mtime_ms(&path);
            if ms == 0 { None } else { Some(ms) }
        } else {
            None
        };
        let size = content.len();
        let is_template = content.trim() == template(file).trim();
        Ok(json!({
            "kind": file,
            "path": path,
            "content": content,
            "size": size,
            "updatedAt": updated_at,
            "template": is_template,
        }))
    }

    pub fn files(&self) -> CoreResult<Vec<Value>> {
        let mut out = Vec::new();
        for kind in MEMORY_FILES {
            out.push(self.read(kind)?);
        }
        Ok(out)
    }

    pub fn write(&self, kind: &str, content: &str) -> CoreResult<Value> {
        let file = require_kind(kind)?;
        if content.len() > MAX_MEMORY_FILE_BYTES {
            return Err(NexusError::new(codes::E_VALIDATION, "Memory content is too large"));
        }
        let path = self.path_for(file)?;
        if !write_file_atomic(&path, content) {
            return Err(NexusError::new(codes::E_FS, format!("Cannot write {file}")));
        }
        self.read(file)
    }
}