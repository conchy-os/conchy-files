//! Файловый буфер Wayland. Отдельный владелец обслуживает запросы и после
//! закрытия окна Files, пока другое приложение не сменит выделение.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use conchy_files::{ops::Mode, thumbs::uri};
use wl_clipboard_rs::{
    copy::{MimeSource, MimeType, Options, Source},
    paste,
};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{Fd, Value},
};

pub const SERVE: &str = "--serve-file-clipboard";
pub const URI_LIST: &str = "text/uri-list";
pub const PORTAL: &str = "application/vnd.portal.filetransfer";
const GNOME: &str = "x-special/gnome-copied-files";

pub fn write_uris(mut writer: impl Write, paths: &[PathBuf]) -> io::Result<()> {
    for path in paths {
        write!(writer, "{}\r\n", uri(path))?;
    }
    writer.flush()
}

fn source(mime: &str, data: Vec<u8>) -> MimeSource {
    MimeSource {
        source: Source::Bytes(data.into_boxed_slice()),
        mime_type: MimeType::Specific(mime.into()),
    }
}

fn formats(paths: &[PathBuf], cut: bool) -> Vec<MimeSource> {
    let mut list = Vec::new();
    let mut gnome = if cut {
        b"cut".to_vec()
    } else {
        b"copy".to_vec()
    };
    for path in paths {
        let url = uri(path);
        list.extend_from_slice(url.as_bytes());
        list.extend_from_slice(b"\r\n");
        gnome.push(b'\n');
        gnome.extend_from_slice(url.as_bytes());
    }
    vec![source(URI_LIST, list), source(GNOME, gnome)]
}

/// Портал выдаёт приложению в песочнице доступ только на чтение выбранных файлов.
/// Соединение должно жить до конца передачи. Посылаем до 16 дескрипторов за раз.
pub fn portal_transfer(paths: &[PathBuf]) -> Result<(Connection, String)> {
    let conn = Connection::session()?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.portal.Documents",
        "/org/freedesktop/portal/documents",
        "org.freedesktop.portal.FileTransfer",
    )?;
    let opts = HashMap::from([("autostop", Value::Bool(false))]);
    let key: String = proxy.call("StartTransfer", &(opts,))?;
    for chunk in paths.chunks(16) {
        let files = chunk
            .iter()
            .map(|path| {
                File::options()
                    .read(true)
                    .custom_flags(libc::O_PATH)
                    .open(path)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let fds: Vec<_> = files.iter().map(Fd::from).collect();
        let opts = HashMap::<&str, Value>::new();
        let () = proxy.call("AddFiles", &(&key, fds, opts))?;
    }
    Ok((conn, key))
}

pub fn serve() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut mode = [0];
    input.read_exact(&mut mode)?;
    let paths = input
        .split(0)
        .map(|p| p.map(|p| PathBuf::from(OsStr::from_bytes(&p))))
        .collect::<io::Result<Vec<_>>>()?;
    ensure!(
        !paths.is_empty() && paths.iter().all(|p| p.is_absolute()),
        "Ожидались абсолютные пути"
    );
    let mut sources = formats(&paths, mode[0] != 0);
    let transfer = portal_transfer(&paths).ok();
    if let Some((_, key)) = &transfer {
        sources.push(source(PORTAL, key.as_bytes().to_vec()));
    }
    let mut opts = Options::new();
    opts.foreground(true).omit_additional_text_mime_types(true);
    let owner = opts.prepare_copy_multi(sources)?;
    let _ = writeln!(io::stdout(), "ready");
    owner.serve()?;
    Ok(())
}

pub fn publish(paths: &[PathBuf], mode: Mode) -> Result<futures::channel::oneshot::Receiver<()>> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg(SERVE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("Нет канала записи")?;
    let mut output = io::BufReader::new(child.stdout.take().context("Нет канала ответа")?);
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = tx.send(());
    });
    input.write_all(&[u8::from(mode == Mode::Move)])?;
    for path in paths {
        input.write_all(path.as_os_str().as_bytes())?;
        input.write_all(&[0])?;
    }
    drop(input);
    let mut response = String::new();
    output.read_line(&mut response)?;
    ensure!(
        response.trim() == "ready",
        "Не удалось установить файловый буфер Wayland"
    );
    Ok(rx)
}

pub fn available() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }
    paste::get_mime_types(paste::ClipboardType::Regular, paste::Seat::Unspecified)
        .is_ok_and(|types| types.contains(URI_LIST) || types.contains(GNOME))
}

pub fn read() -> Option<(Mode, String)> {
    std::env::var_os("WAYLAND_DISPLAY")?;
    for mime in [GNOME, URI_LIST] {
        let Ok((pipe, _)) = paste::get_contents(
            paste::ClipboardType::Regular,
            paste::Seat::Unspecified,
            paste::MimeType::Specific(mime),
        ) else {
            continue;
        };
        let mut text = String::new();
        let limit = 32 * 1024 * 1024;
        if pipe.take(limit + 1).read_to_string(&mut text).ok()? as u64 > limit {
            return None;
        }
        if mime == GNOME {
            let (action, uris) = text.split_once('\n')?;
            let mode = match action.trim() {
                "cut" => Mode::Move,
                "copy" => Mode::Copy,
                _ => return None,
            };
            return Some((mode, uris.to_owned()));
        }
        return Some((Mode::Copy, text));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_formats_keep_names_and_never_advertise_plain_text() {
        let paths = [PathBuf::from("/tmp/a b#1"), PathBuf::from("/tmp/я\n%")];
        let expected = "file:///tmp/a%20b%231\r\nfile:///tmp/%D1%8F%0A%25\r\n";
        let mut drag = Vec::new();
        write_uris(&mut drag, &paths).unwrap();
        assert_eq!(drag, expected.as_bytes());
        for (cut, action) in [(true, "cut"), (false, "copy")] {
            let sources = formats(&paths, cut);
            assert_eq!(sources.len(), 2);
            assert_eq!(sources[0], source(URI_LIST, drag.clone()));
            assert_eq!(
                sources[1],
                source(
                    GNOME,
                    format!("{action}\nfile:///tmp/a%20b%231\nfile:///tmp/%D1%8F%0A%25")
                        .into_bytes()
                )
            );
        }
    }
}
