use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, Password};

use crate::{Format, format, validate_entry_path};

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    mode: u32,
}

impl Entry {
    fn seven(entry: &ArchiveEntry) -> Result<Self> {
        let mode = entry.windows_attributes >> 16;
        ensure!(
            !entry.is_anti_item && mode & 0o170000 != 0o120000,
            "Недопустимый элемент: {}",
            entry.name
        );
        Ok(Self {
            name: entry.name.clone(),
            size: entry.size,
            is_dir: entry.is_directory,
            mode,
        })
    }

    fn validate(&self) -> Result<()> {
        validate_entry_path(&self.name)?;
        ensure!(!self.name.is_empty(), "Пустое имя в архиве");
        Ok(())
    }

    fn extract(&self, root: &Path, data: &mut dyn Read) -> Result<()> {
        self.validate()?;
        let path = root.join(&self.name);
        if self.is_dir {
            fs::create_dir_all(path)?;
        } else {
            // Обычно каталог уже создан предыдущей записью. В этом случае достаточно open.
            let mut options = File::options();
            options
                .write(true)
                .create_new(true)
                .mode(if self.mode == 0 {
                    0o666
                } else {
                    self.mode & 0o777
                });
            let mut file = match options.open(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir_all(path.parent().context("У файла нет родительской папки")?)?;
                    options.open(&path)
                }
                result => result,
            }
            .with_context(|| format!("Не удалось создать {}", self.name))?;
            let mut input = data.take(self.size.saturating_add(1));
            let bytes = if self.size >= 128 * 1024 {
                let mut out = BufWriter::with_capacity(128 * 1024, file);
                let n = io::copy(&mut input, &mut out)?;
                out.flush()?;
                n
            } else {
                io::copy(&mut input, &mut file)?
            };
            ensure!(bytes == self.size, "Неверный размер файла: {}", self.name);
        }
        Ok(())
    }
}

/// Обработчик может остановить просмотр, вернув false. Для ZIP и 7z читаем только оглавление.
pub fn visit_archive(path: &Path, mut visit: impl FnMut(Entry) -> bool) -> Result<()> {
    read_archive(path, None, &mut visit)
}

pub fn validate_archive_entries(path: &Path) -> Result<()> {
    visit_archive(path, |_| true)
}

fn read_archive(
    path: &Path,
    root: Option<&Path>,
    visit: &mut dyn FnMut(Entry) -> bool,
) -> Result<()> {
    let fmt = format(path)?;
    let file = File::open(path)?;
    ensure!(file.metadata()?.len() > 0, "Пустой файл архива");
    let input = BufReader::with_capacity(256 * 1024, file);
    match fmt {
        Format::Zip => {
            let mut zip = zip::ZipArchive::new(input)?;
            for i in 0..zip.len() {
                let info = zip.by_index_data(i)?;
                ensure!(!info.is_symlink(), "Ссылка в архиве: {}", info.name()?);
                let entry = Entry {
                    name: info.name()?.into_owned(),
                    size: info.size(),
                    is_dir: info.is_dir(),
                    mode: info.unix_mode().unwrap_or_default(),
                };
                if let Some(root) = root {
                    entry.extract(root, &mut zip.by_index(i)?)?;
                } else {
                    entry.validate()?;
                    if !visit(entry) {
                        break;
                    }
                }
            }
        }
        Format::SevenZ => {
            let mut archive =
                ArchiveReader::new_with_memory_limit(input, Password::empty(), 512 * 1024)?;
            if let Some(root) = root {
                archive.for_each_entries(|info, data| {
                    Entry::seven(info)
                        .and_then(|entry| entry.extract(root, data))
                        .map_err(|e| sevenz_rust2::Error::Other(format!("{e:#}").into()))?;
                    Ok(true)
                })?;
            } else {
                for info in &archive.archive().files {
                    let entry = Entry::seven(info)?;
                    entry.validate()?;
                    if !visit(entry) {
                        break;
                    }
                }
            }
        }
        _ => {
            let mut stream: Box<dyn Read> = match fmt {
                Format::Tar => Box::new(input),
                Format::TarGz => Box::new(flate2::bufread::MultiGzDecoder::new(input)),
                Format::TarBz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(input)),
                Format::TarXz => {
                    Box::new(lzma_rust2::XzReader::new_mem_limit(input, true, 512 * 1024))
                }
                Format::TarZst => Box::new(zstd::Decoder::with_buffer(input)?),
                _ => unreachable!(),
            };
            let mut archive = tar::Archive::new(&mut stream);
            for item in archive.entries()? {
                let mut item = item?;
                let kind = item.header().entry_type();
                let name =
                    String::from_utf8(item.path_bytes().into_owned()).context("Имя не в UTF-8")?;
                ensure!(
                    kind.is_file() || kind.is_dir() || kind.is_gnu_sparse(),
                    "Ссылка или специальный файл в архиве: {name}"
                );
                let entry = Entry {
                    name,
                    is_dir: kind.is_dir(),
                    size: item.size(),
                    mode: item.header().mode()?,
                };
                if let Some(root) = root {
                    entry.extract(root, &mut item)?;
                } else {
                    entry.validate()?;
                    if !visit(entry) {
                        return Ok(());
                    }
                }
            }
            // TAR заканчивается раньше сжатого потока. Дочитываем для проверки контрольной суммы.
            io::copy(&mut stream, &mut io::sink())?;
        }
    }
    Ok(())
}

fn publish(src: &Path, dest: &Path) -> Result<()> {
    renameat_with(CWD, src, CWD, dest, RenameFlags::NOREPLACE)
        .with_context(|| format!("Не удалось переместить в {}", dest.display()))
}

/// До окончания проверки и распаковки данные остаются в приватной временной папке.
/// В готовом дереве нет ссылок. Существующие каталоги не объединяем.
pub fn extract_archive(path: &Path, dest: &Path) -> Result<()> {
    let dest = std::path::absolute(dest)?;
    let exists = match dest.symlink_metadata() {
        Ok(meta) => {
            ensure!(meta.is_dir(), "Путь не является папкой: {}", dest.display());
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    let parent = if exists {
        &dest
    } else {
        dest.parent().context("Укажите папку назначения")?
    };
    fs::create_dir_all(parent)?;
    let tmp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    read_archive(path, Some(tmp.path()), &mut |_| true)?;
    if !exists {
        return publish(tmp.path(), &dest);
    }
    let mut moves = Vec::new();
    for child in fs::read_dir(tmp.path())? {
        let child = child?;
        let target = dest.join(child.file_name());
        ensure!(
            target.symlink_metadata().is_err(),
            "Уже существует: {}",
            target.display()
        );
        moves.push((child.path(), target));
    }
    for (from, to) in moves {
        publish(&from, &to)?;
    }
    Ok(())
}
