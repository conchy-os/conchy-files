use anyhow::{Result, bail};
use conchy_archive::{create_archive, extract_archive, visit_archive};
use std::io::{self, Write};
use std::path::PathBuf;

const HELP: &str = "Conchy Archive
  conchy-archive create АРХИВ ФАЙЛ_ИЛИ_ПАПКА…
  conchy-archive list АРХИВ
  conchy-archive extract АРХИВ ПАПКА

Форматы — .tar.zst, .zip, .tar.gz, .tar, .tar.xz, .tar.bz2, .7z";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    let paths = args.map(PathBuf::from).collect::<Vec<_>>();
    match (
        command.as_deref().and_then(|s| s.to_str()),
        paths.as_slice(),
    ) {
        (Some("create"), [archive, sources @ ..]) => create_archive(sources, archive),
        (Some("extract"), [archive, dest]) => extract_archive(archive, dest),
        (Some("list"), [archive]) => {
            let mut out = io::BufWriter::new(io::stdout().lock());
            let mut status = Ok(());
            visit_archive(archive, |entry| {
                status = writeln!(out, "{}\t{}", entry.size, entry.name.escape_debug());
                status.is_ok()
            })?;
            match status.and_then(|_| out.flush()) {
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                result => Ok(result?),
            }
        }
        (None | Some("-h" | "--help"), []) => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("{HELP}"),
    }
}
