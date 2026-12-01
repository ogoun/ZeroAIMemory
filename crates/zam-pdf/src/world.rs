//! Мир Typst одной сборки: главный файл `/main.typ`, картинки `/img/<n>.<ext>`, встроенные шрифты
//! и стандартная библиотека (общие для всех сборок, создаются один раз). Других файлов нет —
//! ни файловой системы, ни пакетов, ни системных шрифтов.
use std::collections::HashMap;
use std::sync::LazyLock;

use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

use crate::{Image, Moment, datetime};

/// Встроенные шрифты (`fonts/`, SIL OFL 1.1; лицензия — `deploy/licenses/PDF-FONTS-OFL.txt`).
static FONT_FILES: [&[u8]; 8] = [
    include_bytes!("../fonts/NotoSans-Regular.ttf"),
    include_bytes!("../fonts/NotoSans-Bold.ttf"),
    include_bytes!("../fonts/NotoSans-Italic.ttf"),
    include_bytes!("../fonts/NotoSans-BoldItalic.ttf"),
    include_bytes!("../fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../fonts/NotoSansMath-Regular.ttf"),
    include_bytes!("../fonts/NotoSansSymbols2-Regular.ttf"),
];

/// Шрифты и книга шрифтов — один раз на процесс.
struct Fonts {
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
}

static FONTS: LazyLock<Fonts> = LazyLock::new(|| {
    let fonts: Vec<Font> = FONT_FILES
        .iter()
        .flat_map(|d| Font::iter(Bytes::new(*d)))
        .collect();
    Fonts {
        book: LazyHash::new(FontBook::from_fonts(&fonts)),
        fonts,
    }
});

static LIBRARY: LazyLock<LazyHash<Library>> = LazyLock::new(|| LazyHash::new(Library::default()));

/// `FileId` пути: интернируется один раз на путь (набор путей ограничен — см. `image_path`).
fn file_id(path: &str) -> Option<FileId> {
    let vpath = VirtualPath::new(path).ok()?;
    Some(RootedPath::new(VirtualRoot::Project, vpath).intern())
}

static MAIN: LazyLock<FileId> =
    LazyLock::new(|| file_id("/main.typ").expect("путь главного файла допустим"));

pub(crate) struct ExportWorld {
    main: Source,
    files: HashMap<FileId, Bytes>,
    today: Option<Datetime>,
}

impl ExportWorld {
    pub(crate) fn new(src: String, images: &[Image], created: Moment) -> Self {
        let files = images
            .iter()
            .filter_map(|i| Some((file_id(&i.path)?, Bytes::new(i.data.clone()))))
            .collect();
        ExportWorld {
            main: Source::new(*MAIN, src),
            files,
            today: datetime(Moment {
                hour: 0,
                minute: 0,
                second: 0,
                ..created
            }),
        }
    }
}

impl World for ExportWorld {
    fn library(&self) -> &LazyHash<Library> {
        &LIBRARY
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &FONTS.book
    }

    fn main(&self) -> FileId {
        *MAIN
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == *MAIN {
            Ok(self.main.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == *MAIN {
            return Ok(Bytes::from_string(self.main.text().to_string()));
        }
        self.files.get(&id).cloned().ok_or(FileError::AccessDenied)
    }

    fn font(&self, index: usize) -> Option<Font> {
        FONTS.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        self.today
    }
}
