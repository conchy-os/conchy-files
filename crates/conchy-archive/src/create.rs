use std::fs::{self, File, Metadata};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader, encoder_options::Lzma2Options};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{Format, format, validate_entry_path};

/// Общий обход для всех форматов. Не накапливаем дерево и не идём по ссылкам.
struct Sources {
    roots: Vec<PathBuf>,
    base: PathBuf,
}

impl Sources {
    fn new(paths: &[PathBuf]) -> Result<Self> {
        ensure!(!paths.is_empty(), "Не указаны файлы для упаковки");
        let mut roots = Vec::new();
        for path in paths {
            let path = std::path::absolute(path)?;
            let name = path
                .file_name()
                .context("Укажите файл или папку внутри корневого каталога")?;
            roots.push(path.parent().unwrap().canonicalize()?.join(name));
        }
        roots.sort();
        roots.dedup_by(|next, prev| next.starts_with(&*prev));
        let mut base = roots[0].parent().unwrap().to_owned();
        for root in &roots[1..] {
            while !root.starts_with(&base) {
                ensure!(base.pop(), "Не удалось определить общую папку");
            }
        }
        Ok(Self { roots, base })
    }

    fn walk(&self, mut add: impl FnMut(&str, &Metadata, Option<File>) -> Result<()>) -> Result<()> {
        let mut pending = self.roots.clone();
        while let Some(path) = pending.pop() {
            let name = path
                .strip_prefix(&self.base)?
                .to_str()
                .with_context(|| format!("Имя не в UTF-8: {}", path.display()))?;
            validate_entry_path(name)?;
            let meta = path
                .symlink_metadata()
                .with_context(|| path.display().to_string())?;
            if meta.is_dir() {
                add(name, &meta, None)?;
                for child in fs::read_dir(&path)? {
                    pending.push(child?.path());
                }
            } else {
                ensure!(
                    meta.is_file(),
                    "Ссылки и специальные файлы не поддерживаются: {name}"
                );
                let file = File::options()
                    .read(true)
                    .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                    .open(&path)
                    .with_context(|| path.display().to_string())?;
                add(name, &meta, Some(file))?;
            }
        }
        Ok(())
    }

    fn tar<W: Write>(&self, writer: W) -> Result<W> {
        let mut tar = tar::Builder::new(writer);
        self.walk(|name, meta, file| {
            let mut header = tar::Header::new_gnu();
            header.set_metadata(meta);
            if let Some(file) = file {
                let mut data = file.take(meta.len());
                tar.append_data(&mut header, name, &mut data)?;
                ensure!(
                    data.limit() == 0,
                    "Файл изменился во время упаковки: {name}"
                );
            } else {
                tar.append_data(&mut header, name, io::empty())?;
            }
            Ok(())
        })?;
        Ok(tar.into_inner()?)
    }

    fn zip(&self, writer: &mut BufWriter<&mut File>) -> Result<()> {
        let mut zip = ZipWriter::new(writer);
        self.walk(|name, meta, file| {
            let options = SimpleFileOptions::default().unix_permissions(meta.permissions().mode());
            if let Some(mut file) = file {
                zip.start_file(
                    name,
                    options
                        .compression_method(zip::CompressionMethod::Deflated)
                        .compression_level(Some(1))
                        .large_file(meta.len() >= 4_000_000_000),
                )?;
                io::copy(&mut file, &mut zip)?;
            } else {
                zip.add_directory(name, options)?;
            }
            Ok(())
        })?;
        zip.finish()?;
        Ok(())
    }

    fn seven_zip(&self, writer: &mut BufWriter<&mut File>) -> Result<()> {
        let mut archive = ArchiveWriter::new(writer)?;
        archive.set_content_methods(vec![Lzma2Options::from_level(1).into()]);
        // Один словарь на группу небольших файлов. Ограничиваем число открытых дескрипторов.
        let mut entries = Vec::new();
        let mut readers = Vec::new();
        self.walk(|name, meta, file| {
            let mut entry = if meta.is_dir() {
                ArchiveEntry::new_directory(name)
            } else {
                ArchiveEntry::new_file(name)
            };
            entry.has_windows_attributes = true;
            entry.windows_attributes = (meta.permissions().mode() << 16)
                | 0x8000
                | if meta.is_dir() { 0x10 } else { 0x20 };
            if let Some(file) = file.filter(|_| meta.len() != 0) {
                entries.push(entry);
                readers.push(SourceReader::new(file));
                if readers.len() >= 64 {
                    archive.push_archive_entries(
                        std::mem::take(&mut entries),
                        std::mem::take(&mut readers),
                    )?;
                }
            } else {
                entry.has_stream = false;
                archive.push_archive_entry::<File>(entry, None)?;
            }
            Ok(())
        })?;
        if !entries.is_empty() {
            archive.push_archive_entries(entries, readers)?;
        }
        archive.finish()?;
        Ok(())
    }
}

/// Записывает новый архив рядом с временным файлом, не заменяя существующие данные.
pub fn create_archive(paths: &[PathBuf], dest: &Path) -> Result<()> {
    let fmt = format(dest)?;
    let dest = std::path::absolute(dest)?;
    let sources = Sources::new(paths)?;
    let parent = dest.parent().context("Укажите путь к архиву")?;
    fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    ensure!(
        !sources.roots.iter().any(|root| parent.starts_with(root)),
        "Архив нельзя создать внутри упаковываемой папки"
    );
    ensure!(
        dest.symlink_metadata().is_err(),
        "Уже существует: {}",
        dest.display()
    );
    let mut tmp = tempfile::NamedTempFile::new_in(&parent)?;
    let mut output = BufWriter::with_capacity(256 * 1024, tmp.as_file_mut());
    match fmt {
        Format::Zip => sources.zip(&mut output)?,
        Format::SevenZ => sources.seven_zip(&mut output)?,
        Format::Tar => {
            sources.tar(&mut output)?;
        }
        Format::TarGz => {
            sources
                .tar(flate2::write::GzEncoder::new(
                    &mut output,
                    flate2::Compression::fast(),
                ))?
                .finish()?;
        }
        Format::TarBz2 => {
            sources
                .tar(bzip2::write::BzEncoder::new(
                    &mut output,
                    bzip2::Compression::fast(),
                ))?
                .finish()?;
        }
        Format::TarXz => {
            sources
                .tar(lzma_rust2::XzWriter::new(
                    &mut output,
                    lzma_rust2::XzOptions::with_preset(1),
                )?)?
                .finish()?;
        }
        Format::TarZst => {
            let mut zstd = zstd::Encoder::new(&mut output, 1)?;
            let threads = std::thread::available_parallelism().map_or(1, usize::from);
            if threads > 1 {
                zstd.multithread((threads - 1).min(8) as u32)?;
            }
            zstd.include_checksum(true)?;
            sources.tar(zstd)?.finish()?;
        }
    }
    output.flush()?;
    drop(output);
    tmp.persist_noclobber(dest)?;
    Ok(())
}
