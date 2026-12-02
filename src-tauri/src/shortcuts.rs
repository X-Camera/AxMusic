//! 批量创建 Windows 快捷方式（.lnk）。
//!
//! 用途：把库内分散在不同文件夹的歌曲快捷方式集中到一个目录，方便整目录上传手机。
//! .lnk 是几百字节的 Shell Link 文件，**不复制音频内容**；创建前只 stat 目标是否存在，
//! 目标路径按绝对路径（含 NAS/UNC）写入。
//!
//! 同名策略：
//! - 目标目录已有指向**同一首歌**的快捷方式 → 跳过（重复导出不产生副本）
//! - 同名但指向别的文件 → 自动加 ` (2)`、` (3)`… 后缀，不覆盖任何已有文件

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ShortcutItem {
    /// 音频绝对路径（快捷方式目标）
    pub target: PathBuf,
    /// 默认快捷方式文件名（不含 .lnk，通常取音频文件名主名）
    pub base: String,
    /// 快捷方式描述（资源管理器悬浮提示，通常 `歌手 - 歌名`）
    pub description: String,
}

#[derive(Debug, Default)]
pub struct ShortcutOutcome {
    pub created: usize,
    /// 已存在指向同一目标的快捷方式，跳过
    pub skipped: usize,
    pub failed: usize,
    /// 失败明细（最多 20 条）
    pub errors: Vec<String>,
}

#[cfg(not(windows))]
pub fn create_many(
    _dir: &std::path::Path,
    _items: &[ShortcutItem],
) -> Result<ShortcutOutcome, String> {
    Err("创建快捷方式仅支持 Windows".into())
}

#[cfg(windows)]
pub use imp::create_many;

#[cfg(windows)]
mod imp {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    use super::{ShortcutItem, ShortcutOutcome};

    /// 同名候选最多试到 999，防病态目录里死循环
    const MAX_SAME_NAME: usize = 999;

    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_path(p: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn paths_eq(a: &Path, b: &Path) -> bool {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }

    /// 读取已有 .lnk 的目标路径；不是快捷方式/读取失败返回 None。
    fn read_target(lnk: &Path) -> Option<PathBuf> {
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let persist: IPersistFile = link.cast().ok()?;
            let lw = wide_path(lnk);
            persist.Load(PCWSTR::from_raw(lw.as_ptr()), STGM_READ).ok()?;
            let mut buf = vec![0u16; 32768];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let len = buf.iter().position(|&c| c == 0)?;
            if len == 0 {
                return None;
            }
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
        }
    }

    fn write_shortcut(
        lnk: &Path,
        target: &Path,
        description: &str,
    ) -> windows::core::Result<()> {
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let tw = wide_path(target);
            link.SetPath(PCWSTR::from_raw(tw.as_ptr()))?;
            if let Some(parent) = target.parent() {
                let pw = wide_path(parent);
                link.SetWorkingDirectory(PCWSTR::from_raw(pw.as_ptr()))?;
            }
            if !description.is_empty() {
                let dw = wide_str(description);
                link.SetDescription(PCWSTR::from_raw(dw.as_ptr()))?;
            }
            let persist: IPersistFile = link.cast()?;
            let lw = wide_path(lnk);
            persist.Save(PCWSTR::from_raw(lw.as_ptr()), BOOL(1))?;
        }
        Ok(())
    }

    /// 文件名主名截断：Windows 单段名上限 255 UTF-16 单元，给 `.lnk` 与序号留余量。
    fn clip_base(base: &str) -> String {
        let trimmed = base.trim().trim_end_matches('.');
        let out: String = trimmed.chars().take(180).collect();
        if out.is_empty() {
            "track".into()
        } else {
            out
        }
    }

    enum Slot {
        Free(PathBuf),
        Already,
        Exhausted,
    }

    /// 选一个可用文件名：批内重名加序号；磁盘同名但指向同一目标 → Already。
    fn pick_slot(dir: &Path, base: &str, target: &Path, used: &HashSet<String>) -> Slot {
        for n in 1..=MAX_SAME_NAME {
            let name = if n == 1 {
                format!("{base}.lnk")
            } else {
                format!("{base} ({n}).lnk")
            };
            let file = dir.join(name);
            let key = file.to_string_lossy().to_lowercase();
            if used.contains(&key) {
                continue;
            }
            if !file.exists() {
                return Slot::Free(file);
            }
            if read_target(&file).is_some_and(|t| paths_eq(&t, target)) {
                return Slot::Already;
            }
        }
        Slot::Exhausted
    }

    fn push_error(errors: &mut Vec<String>, path: &Path, msg: &str) {
        if errors.len() < 20 {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string_lossy().to_string());
            errors.push(format!("{name}：{msg}"));
        }
    }

    pub fn create_many(dir: &Path, items: &[ShortcutItem]) -> Result<ShortcutOutcome, String> {
        if !dir.is_dir() {
            return Err("目标目录不存在".into());
        }
        // Shell Link COM 需要 COM；每次调用配平 CoUninitialize（S_FALSE 也需配平）。
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|e| format!("初始化 COM 失败：{e}"))?;
        let mut out = ShortcutOutcome::default();
        let mut used: HashSet<String> = HashSet::new();
        for item in items {
            if !item.target.is_file() {
                out.failed += 1;
                push_error(&mut out.errors, &item.target, "文件不存在");
                continue;
            }
            let base = clip_base(&item.base);
            match pick_slot(dir, &base, &item.target, &used) {
                Slot::Already => out.skipped += 1,
                Slot::Exhausted => {
                    out.failed += 1;
                    push_error(&mut out.errors, &item.target, "同名快捷方式过多，无法新建");
                }
                Slot::Free(lnk) => match write_shortcut(&lnk, &item.target, &item.description) {
                    Ok(()) => {
                        out.created += 1;
                        used.insert(lnk.to_string_lossy().to_lowercase());
                    }
                    Err(e) => {
                        out.failed += 1;
                        push_error(&mut out.errors, &item.target, &e.to_string());
                    }
                },
            }
        }
        unsafe { CoUninitialize() };
        Ok(out)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::Path;

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "axmusic-shortcut-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::write(path, b"x").unwrap();
    }

    fn item(target: &Path, base: &str) -> ShortcutItem {
        ShortcutItem {
            target: target.to_path_buf(),
            base: base.into(),
            description: format!("{base} - 描述"),
        }
    }

    #[test]
    fn creates_shortcut_and_skips_same_target() {
        let dir = temp_dir("create");
        let target = dir.join("周杰伦 - 晴天.flac");
        touch(&target);
        let items = [item(&target, "周杰伦 - 晴天")];

        let out = create_many(&dir, &items).unwrap();
        assert_eq!((out.created, out.skipped, out.failed), (1, 0, 0));
        assert!(dir.join("周杰伦 - 晴天.lnk").is_file());

        // 重复导出同一目标：跳过，不再产生副本
        let out = create_many(&dir, &items).unwrap();
        assert_eq!((out.created, out.skipped, out.failed), (0, 1, 0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_name_different_target_gets_suffix() {
        let dir = temp_dir("suffix");
        let a = dir.join("a.flac");
        let b = dir.join("b.flac");
        touch(&a);
        touch(&b);

        let out = create_many(&dir, &[item(&a, "同名")]).unwrap();
        assert_eq!(out.created, 1);
        let out = create_many(&dir, &[item(&b, "同名")]).unwrap();
        assert_eq!(out.created, 1);
        assert!(dir.join("同名.lnk").is_file());
        assert!(dir.join("同名 (2).lnk").is_file());

        // 批内重名同样加序号
        let out = create_many(&dir, &[item(&a, "同名2"), item(&b, "同名2")]).unwrap();
        assert_eq!(out.created, 2);
        assert!(dir.join("同名2.lnk").is_file());
        assert!(dir.join("同名2 (2).lnk").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
