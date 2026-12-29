//! The fonts that apps get, as files that they map. So each one is in memory only once.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use frt_ipc::FileFd;
use frt_ipc::handle::Handle;
use frt_ui::Font;

use crate::proto::{FontInfo, FontPurpose};

/// The best one first. The names of the files are the same in all distributions.
const KNOWN: [(FontPurpose, &[(&str, &str)]); 3] = [
    (
        FontPurpose::Text,
        &[
            ("Ubuntu Sans", "UbuntuSans[wdth,wght].ttf"),
            ("Adwaita Sans", "AdwaitaSans-Regular.ttf"),
            ("Noto Sans", "NotoSans-Regular.ttf"),
            ("Noto Sans", "NotoSans[wght].ttf"),
            ("Cantarell", "Cantarell-VF.otf"),
            ("DejaVu Sans", "DejaVuSans.ttf"),
            ("Liberation Sans", "LiberationSans-Regular.ttf"),
        ],
    ),
    (
        FontPurpose::Code,
        &[
            ("Ubuntu Sans Mono", "UbuntuSansMono[wght].ttf"),
            ("Adwaita Mono", "AdwaitaMono-Regular.ttf"),
            ("Noto Sans Mono", "NotoSansMono-Regular.ttf"),
            ("Noto Sans Mono", "NotoSansMono[wght].ttf"),
            ("DejaVu Sans Mono", "DejaVuSansMono.ttf"),
            ("Liberation Mono", "LiberationMono-Regular.ttf"),
        ],
    ),
    (
        FontPurpose::Emoji,
        &[("Noto Color Emoji", "NotoColorEmoji.ttf")],
    ),
];
/// For letters that the others do not have.
const MORE: [(&str, &str); 3] = [
    ("Noto Sans CJK", "NotoSansCJK-Regular.ttc"),
    ("DejaVu Sans", "DejaVuSans.ttf"),
    ("Unifont", "unifont.otf"),
];
/// Folders within folders. Links are not followed.
const MAX_DEPTH: usize = 6;

pub struct Fonts {
    /// The number of a font is its place here.
    found: Vec<(FontInfo, File)>,
}

impl Fonts {
    /// Open all of them, before the service locks itself.
    pub fn open(folder: &Path) -> Self {
        let mut files = Vec::new();
        collect(folder, 0, &mut files);
        // The same choice each time, in whatever order the folder has them.
        files.sort();
        let mut fonts = Self { found: Vec::new() };
        for (purpose, names) in KNOWN {
            let found = names
                .iter()
                .any(|name| fonts.add(&files, purpose.clone(), name));
            if !found && purpose == FontPurpose::Text {
                fonts.add_any(&files);
            }
        }
        for name in MORE {
            fonts.add(&files, FontPurpose::Other, &name);
        }
        fonts
    }

    fn add(&mut self, files: &[PathBuf], purpose: FontPurpose, name: &(&str, &str)) -> bool {
        let is_it = |path: &&PathBuf| path.file_name().is_some_and(|file| file == name.1);
        let Some(path) = files.iter().find(is_it) else {
            return false;
        };
        let is_there = |(info, _): &(FontInfo, File)| info.family == name.0;
        !self.found.iter().any(is_there) && self.add_file(path, purpose, name.0).is_ok()
    }

    fn add_file(&mut self, path: &Path, purpose: FontPurpose, family: &str) -> io::Result<()> {
        let file = File::open(path)?;
        let info = FontInfo {
            id: self.found.len() as u32,
            purpose,
            family: family.into(),
            index: 0,
            size: file.metadata()?.len(),
        };
        self.found.push((info, file));
        Ok(())
    }

    /// Without any of the known ones, some letters are better than none.
    fn add_any(&mut self, files: &[PathBuf]) {
        let is_font = |path: &&PathBuf| {
            let end = path.extension().and_then(|end| end.to_str());
            matches!(end, Some("ttf" | "otf" | "ttc"))
        };
        for path in files.iter().filter(is_font) {
            if self.add_file(path, FontPurpose::Text, "Text").is_ok() {
                return;
            }
        }
    }

    pub fn list(&self) -> Vec<FontInfo> {
        self.found.iter().map(|(info, _)| info.clone()).collect()
    }

    /// For what the service draws itself: the font for text, then all that may have other letters.
    pub fn own(&self) -> Vec<Font> {
        let has_letters = |(info, _): &&(FontInfo, File)| info.purpose != FontPurpose::Code;
        let fonts = self.found.iter().filter(has_letters);
        fonts
            .filter_map(|(info, file)| Font::mapped(file, info.size).ok())
            .collect()
    }

    pub fn file(&self, id: u32) -> Option<FileFd> {
        let (_, file) = self.found.get(id as usize)?;
        FileFd::from_received(file.try_clone().ok()?.into()).ok()
    }
}

fn collect(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() && depth < MAX_DEPTH => {
                collect(&entry.path(), depth + 1, files);
            }
            Ok(kind) if kind.is_file() => files.push(entry.path()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_purpose_gets_the_best_font_that_is_there() {
        let folder = std::env::temp_dir().join(format!("frt-fonts-{}", std::process::id()));
        fs::create_dir_all(folder.join("a/b")).unwrap();
        let name = |fonts: &Fonts| {
            let list = fonts.list();
            list.iter()
                .map(|font| (font.purpose.clone(), font.family.clone(), font.size))
                .collect::<Vec<_>>()
        };
        fs::write(folder.join("Strange.otf"), "1").unwrap();
        let only = name(&Fonts::open(&folder));
        assert_eq!(only, [(FontPurpose::Text, "Text".into(), 1)]);

        fs::write(folder.join("a/b/DejaVuSans.ttf"), "12").unwrap();
        fs::write(folder.join("a/NotoSans-Regular.ttf"), "123").unwrap();
        fs::write(folder.join("a/DejaVuSansMono.ttf"), "1234").unwrap();
        let fonts = Fonts::open(&folder);
        let expected = [
            (FontPurpose::Text, "Noto Sans".into(), 3),
            (FontPurpose::Code, "DejaVu Sans Mono".into(), 4),
            (FontPurpose::Other, "DejaVu Sans".into(), 2),
        ];
        assert_eq!(name(&fonts), expected);
        assert_eq!(fonts.file(1).unwrap().size(), 4);
        assert!(fonts.file(3).is_none());
        fs::remove_dir_all(folder).unwrap();
    }
}
