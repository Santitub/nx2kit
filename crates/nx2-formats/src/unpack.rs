//! Recursive expansion of container files: `.zs` → payload, SARC → members,
//! BFTTF → TTF/OTF.

use crate::{bfttf, sarc, zs};

const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Step {
    Decompressed,
    Archive,
    Font,
}

#[derive(Debug)]
pub struct Unpacked {
    /// Relative path of the produced file.
    pub path: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub files: Vec<Unpacked>,
    pub steps: Vec<Step>,
    pub errors: Vec<(String, String)>,
}

/// Expands `data` (named `name`) as far as possible. Returns the leaves; a
/// file that is not a container is returned unchanged. SARC members land in
/// a `<archive>.d/` directory, keeping their internal subdirectories.
pub fn unpack(name: &str, data: Vec<u8>) -> Report {
    let mut report = Report::default();
    expand(name.to_string(), data, 0, &mut report);
    report
}

fn expand(path: String, data: Vec<u8>, depth: usize, report: &mut Report) {
    if depth > MAX_DEPTH {
        report
            .errors
            .push((path.clone(), "nesting too deep".into()));
        report.files.push(Unpacked { path, data });
        return;
    }
    let lower = path.to_ascii_lowercase();

    if lower.ends_with(".zs") && zs::is_frame(&data) {
        match zs::decompress(&data) {
            Ok(inner) => {
                report.steps.push(Step::Decompressed);
                expand(path[..path.len() - 3].to_string(), inner, depth + 1, report);
            }
            Err(e) => {
                report.errors.push((path.clone(), e.to_string()));
                report.files.push(Unpacked { path, data });
            }
        }
        return;
    }

    if sarc::is_sarc(&data) {
        match sarc::entries(&data) {
            Ok(entries) => {
                report.steps.push(Step::Archive);
                let dir = format!("{path}.d");
                for e in entries {
                    let member = sanitize_member(&e.name);
                    expand(
                        format!("{dir}/{member}"),
                        e.data.to_vec(),
                        depth + 1,
                        report,
                    );
                }
            }
            Err(e) => {
                report.errors.push((path.clone(), e.to_string()));
                report.files.push(Unpacked { path, data });
            }
        }
        return;
    }

    if lower.ends_with(".bfttf") || lower.ends_with(".bfotf") {
        if let Some(font) = bfttf::decode(&data) {
            report.steps.push(Step::Font);
            let stem = &path[..path.len() - 6];
            let ext = bfttf::extension(&font);
            report.files.push(Unpacked {
                path: format!("{stem}.{ext}"),
                data: font,
            });
            return;
        }
    }

    report.files.push(Unpacked { path, data });
}

/// Whether `rel` is a relative `/`-separated path that stays inside the
/// folder it is joined to on every platform: no empty, `.` or `..`
/// component, no `\`, no drive (`:`), no control characters and no
/// Windows device name (`CON`, `nul.txt`). The same rule as
/// `nx2_core::nup::safe_name`, applied to each component.
pub fn safe_rel_path(rel: &str) -> bool {
    rel.split('/').all(|p| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && !p.contains(['\\', ':'])
            && !p.chars().any(char::is_control)
            && !windows_device(p)
    })
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9` and `LPT1`-`LPT9`, with any
/// extension and in any case: Windows opens the device, not a file.
fn windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && matches!(upper.as_bytes()[3], b'1'..=b'9'))
}

/// Keeps the member's subdirectories but drops anything that could escape
/// the archive directory.
fn sanitize_member(name: &str) -> String {
    let parts: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    if parts.is_empty() {
        "unnamed".into()
    } else {
        parts.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sarc::tests::build;

    #[test]
    fn unsafe_relative_paths() {
        for ok in [
            "a",
            "Data/x.bin",
            "cone.d/x",
            "COM0",
            "LPT10",
            "console.txt",
        ] {
            assert!(safe_rel_path(ok), "{ok}");
        }
        for bad in [
            "", "../x", "a/./b", "a//b", "/abs", "a\\b", "C:x", "a\nb", "a\0b", "CON", "nul.txt",
            "Aux.bin", "dir/com1", "lpt9.log", "PRN ",
        ] {
            assert!(!safe_rel_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn expands_nested_containers() {
        let inner = zstd::bulk::compress(b"BYML payload", 3).unwrap();
        let sarc = build(&[("Actor/a.bgyml.zs", &inner), ("../evil.txt", b"x")]);
        let outer = zstd::bulk::compress(&sarc, 3).unwrap();
        let r = unpack("Pack/Actor.pack.zs", outer);
        let mut paths: Vec<_> = r.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "Pack/Actor.pack.d/Actor/a.bgyml",
                "Pack/Actor.pack.d/evil.txt"
            ]
        );
        let a = r
            .files
            .iter()
            .find(|f| f.path.ends_with("a.bgyml"))
            .unwrap();
        assert_eq!(a.data, b"BYML payload");
        assert!(r.errors.is_empty());
    }

    #[test]
    fn leaves_plain_files_alone() {
        let r = unpack("Logic/a.ainb", b"AIB ".to_vec());
        assert_eq!(r.files.len(), 1);
        assert!(r.steps.is_empty());
    }
}
