//! Content categories and file selection.

use std::fmt;
use std::str::FromStr;

use regex::Regex;
use serde::Serialize;

use crate::nup::Section;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Video,
    Audio,
    Archive,
    Texture,
    Font,
    Shader,
    Exefs,
    Other,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Video,
        Category::Audio,
        Category::Archive,
        Category::Texture,
        Category::Font,
        Category::Shader,
        Category::Exefs,
        Category::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Archive => "archive",
            Self::Texture => "texture",
            Self::Font => "font",
            Self::Shader => "shader",
            Self::Exefs => "exefs",
            Self::Other => "other",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Video => "cutscenes (webm, usm, bk2)",
            Self::Audio => "music, voice and effects (bwav, bars)",
            Self::Archive => "containers (zs, pack, sarc)",
            Self::Texture => "textures and models (bntx, bfres, Tex/)",
            Self::Font => "fonts (bfttf, bffnt)",
            Self::Shader => "shader binaries (bfsha, nvn)",
            Self::Exefs => "executables (main, NPDM)",
            Self::Other => "everything else",
        }
    }

    /// Classifies a file by section and path. Order matters: the first
    /// matching rule wins.
    pub fn of(section: Section, path: &str) -> Category {
        if section == Section::Exefs {
            return Category::Exefs;
        }
        let low = path.to_ascii_lowercase();
        let base = low.rsplit('/').next().unwrap_or(&low);
        let ext = base.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        let wrapped = format!("/{low}/");
        let components: Vec<&str> = low.split('/').collect();

        const VIDEO: &[&str] = &["webm", "usm", "bk2", "ivf"];
        const AUDIO: &[&str] = &["bwav", "ast", "bars", "fsb", "wav"];
        const ARCHIVE: &[&str] = &[
            "pack",
            "zs",
            "szs",
            "sarc",
            "bfarc",
            "bactorpack",
            "bares",
            "zstd",
            "bactorinfo",
        ];
        const FONT: &[&str] = &["bfttf", "bffnt", "ttf", "ttc", "otf", "bfot"];
        const SHADER: &[&str] = &[
            "nvessh", "bfsha", "sharcb", "spv", "nvn", "gshb", "bnsh", "bushvt",
        ];
        const TEXTURE: &[&str] = &["bntx", "bfres"];

        if wrapped.contains("/movie/") || VIDEO.contains(&ext) {
            Category::Video
        } else if wrapped.contains("/sound/") || AUDIO.contains(&ext) {
            Category::Audio
        } else if TEXTURE.contains(&ext)
            || components
                .iter()
                .any(|c| *c == "tex" || c.starts_with("texture"))
        {
            Category::Texture
        } else if wrapped.contains("/pack/") || ARCHIVE.contains(&ext) {
            Category::Archive
        } else if components.iter().any(|c| c.starts_with("font")) || FONT.contains(&ext) {
            Category::Font
        } else if components.iter().any(|c| c.starts_with("shader")) || SHADER.contains(&ext) {
            Category::Shader
        } else {
            Category::Other
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Category {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let c = match s.to_ascii_lowercase().as_str() {
            "video" | "videos" | "movie" | "cutscene" | "cutscenes" => Self::Video,
            "audio" | "sound" | "music" => Self::Audio,
            "archive" | "archives" | "pack" | "packs" => Self::Archive,
            "texture" | "textures" | "tex" => Self::Texture,
            "font" | "fonts" => Self::Font,
            "shader" | "shaders" => Self::Shader,
            "exefs" | "exe" | "code" => Self::Exefs,
            "other" | "misc" => Self::Other,
            _ => return Err(format!("unknown category {s:?}")),
        };
        Ok(c)
    }
}

/// One term of an `--only` / `--exclude` list.
#[derive(Debug, Clone)]
pub enum Pattern {
    Category(Category),
    /// Whole section (`romfs`).
    Section(Section),
    /// Regular expression matched against `section/path`.
    Regex(Regex),
}

impl Pattern {
    pub fn parse(term: &str) -> Result<Self, String> {
        if let Ok(c) = term.parse() {
            return Ok(Pattern::Category(c));
        }
        if term.eq_ignore_ascii_case("romfs") {
            return Ok(Pattern::Section(Section::Romfs));
        }
        Regex::new(&format!("(?i){term}"))
            .map(Pattern::Regex)
            .map_err(|e| format!("{term:?} is neither a category nor a valid regex: {e}"))
    }

    fn matches(&self, section: Section, path: &str, full: &str) -> bool {
        match self {
            Pattern::Category(c) => Category::of(section, path) == *c,
            Pattern::Section(s) => *s == section,
            Pattern::Regex(re) => re.is_match(full),
        }
    }
}

/// File selection: `include` (any term matches) minus `exclude`, optionally
/// restricted to romfs path prefixes.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub include: Vec<Pattern>,
    pub exclude: Vec<Pattern>,
    /// Lower-case romfs directory prefixes, matched by whole path components.
    pub prefixes: Vec<String>,
}

impl Selection {
    pub fn matches(&self, section: Section, path: &str) -> bool {
        let full = format!("{}/{}", section.as_str(), path);
        if !self.prefixes.is_empty() {
            let low = path.to_ascii_lowercase();
            let hit = section == Section::Romfs
                && self
                    .prefixes
                    .iter()
                    .any(|p| low == *p || low.starts_with(&format!("{p}/")));
            if !hit {
                return false;
            }
        }
        if !self.include.is_empty() && !self.include.iter().any(|p| p.matches(section, path, &full))
        {
            return false;
        }
        !self.exclude.iter().any(|p| p.matches(section, path, &full))
    }

    pub fn with_prefixes<I: IntoIterator<Item = S>, S: AsRef<str>>(mut self, prefixes: I) -> Self {
        self.prefixes = prefixes
            .into_iter()
            .map(|p| p.as_ref().trim_matches('/').to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_like_the_reference_tool() {
        assert_eq!(
            Category::of(Section::Romfs, "Event/Movie/Dm_Title.webm"),
            Category::Video
        );
        assert_eq!(
            Category::of(Section::Romfs, "Sound/Resource/Stream/a.bwav"),
            Category::Audio
        );
        assert_eq!(
            Category::of(Section::Romfs, "Tex/Mt_Face_Alb.bntx.zs"),
            Category::Texture
        );
        assert_eq!(
            Category::of(Section::Romfs, "Model/Player.bfres.zs"),
            Category::Archive
        );
        assert_eq!(
            Category::of(Section::Romfs, "Font2/Main.bfttf"),
            Category::Font
        );
        assert_eq!(Category::of(Section::Exefs, "main"), Category::Exefs);
        assert_eq!(
            Category::of(Section::Romfs, "Logic/x.ainb"),
            Category::Other
        );
    }

    #[test]
    fn selection_combines_terms() {
        let sel = Selection {
            include: vec![
                Pattern::parse("video").unwrap(),
                Pattern::parse("Logic/.*ainb").unwrap(),
            ],
            exclude: vec![Pattern::parse("Dm_Kokiri").unwrap()],
            prefixes: vec![],
        };
        assert!(sel.matches(Section::Romfs, "Event/Movie/Dm_Title.webm"));
        assert!(!sel.matches(Section::Romfs, "Event/Movie/Dm_Kokiri.webm"));
        assert!(sel.matches(Section::Romfs, "Logic/a.ainb"));
        assert!(!sel.matches(Section::Romfs, "Tex/a.bntx"));
    }

    #[test]
    fn prefixes_match_whole_components() {
        let sel = Selection::default().with_prefixes(["Tex/Ui"]);
        assert!(sel.matches(Section::Romfs, "Tex/UI/a.bntx"));
        assert!(!sel.matches(Section::Romfs, "Tex/UiExtra/a.bntx"));
        assert!(!sel.matches(Section::Exefs, "Tex/Ui/main"));
    }
}
