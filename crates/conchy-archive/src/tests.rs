use std::fs;

use super::*;

#[test]
fn recognizes_archives_case_insensitively() {
    for name in [
        "a.zip",
        "A.ZIP",
        "pkg.tar",
        "pkg.tar.gz",
        "pkg.TAR.GZ",
        "pkg.tgz",
        "pkg.tar.xz",
        "pkg.txz",
        "pkg.tar.zst",
        "pkg.tzst",
        "pkg.tar.bz2",
        "pkg.tbz2",
        "backup.7z",
        "BACKUP.7Z",
    ] {
        assert!(is_archive(Path::new(name)), "{name} должен быть архивом");
    }
    for name in ["readme.txt", "photo.png", "archive.gz", "noext"] {
        assert!(!is_archive(Path::new(name)), "{name} не архив");
    }
}

#[test]
fn strips_compound_and_simple_extensions() {
    assert_eq!(
        archive_stem(Path::new("/tmp/release-1.0.tar.gz")),
        "release-1.0"
    );
    assert_eq!(archive_stem(Path::new("/tmp/DATA.TAR.ZST")), "DATA");
    assert_eq!(archive_stem(Path::new("/tmp/backup.tar.bz2")), "backup");
    assert_eq!(archive_stem(Path::new("/tmp/photos.zip")), "photos");
    assert_eq!(archive_stem(Path::new("/tmp/docs.7z")), "docs");
    assert_eq!(archive_stem(Path::new("/tmp/pkg.tgz")), "pkg");
}

#[test]
fn tar_gz_roundtrip_create_and_extract() {
    let base = std::env::temp_dir().join(format!("conchy-archive-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src_dir = base.join("src");
    fs::create_dir_all(src_dir.join("nested")).unwrap();
    fs::write(src_dir.join("hello.txt"), "привет, архив").unwrap();
    fs::write(src_dir.join("nested/data.bin"), [1u8, 2, 3, 4]).unwrap();

    let archive_path = base.join("bundle.tar.gz");
    create_archive(
        &[src_dir.join("hello.txt"), src_dir.join("nested")],
        &archive_path,
    )
    .unwrap();
    assert!(archive_path.is_file());

    let out_dir = base.join("out");
    extract_archive(&archive_path, &out_dir).unwrap();
    assert_eq!(
        fs::read_to_string(out_dir.join("hello.txt")).unwrap(),
        "привет, архив"
    );
    assert_eq!(
        fs::read(out_dir.join("nested/data.bin")).unwrap(),
        vec![1u8, 2, 3, 4]
    );

    fs::remove_dir_all(&base).unwrap();
}

fn build_single_entry_tar(name: &str, content: &[u8]) -> Vec<u8> {
    let mut hdr = [0u8; 512];
    let name_bytes = name.as_bytes();
    hdr[..name_bytes.len()].copy_from_slice(name_bytes);
    hdr[100..107].copy_from_slice(b"0000644");
    hdr[108..115].copy_from_slice(b"0000000");
    hdr[116..123].copy_from_slice(b"0000000");
    let size_str = format!("{:011o}", content.len());
    hdr[124..135].copy_from_slice(size_str.as_bytes());
    hdr[136..147].copy_from_slice(b"00000000000");
    hdr[148..156].fill(b' ');
    hdr[156] = b'0';
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let chksum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
    let chksum_str = format!("{chksum:06o}\0 ");
    hdr[148..156].copy_from_slice(chksum_str.as_bytes());

    let mut buf = Vec::with_capacity(512 + 512 + 1024);
    buf.extend_from_slice(&hdr);
    buf.extend_from_slice(content);
    let rem = content.len() % 512;
    if rem != 0 {
        buf.resize(buf.len() + (512 - rem), 0);
    }
    buf.resize(buf.len() + 1024, 0);
    buf
}

#[test]
fn rejects_zip_slip_traversal_entries() {
    for safe in [
        "hello.txt",
        "dir/file.txt",
        "./rel/path",
        "a..b/c",
        "dir/..hidden",
    ] {
        assert!(
            validate_entry_path(safe).is_ok(),
            "{safe} должен быть разрешён"
        );
    }
    for bad in [
        "../escape.txt",
        "a/../../escape.txt",
        "/tmp/evil",
        "\\windows\\evil",
        "C:\\Windows\\win.ini",
        "C:/evil.txt",
        "bad\0name.txt",
        "a\\..\\escape.txt",
    ] {
        let err = validate_entry_path(bad).unwrap_err().to_string();
        assert!(
            err.contains("Архив содержит небезопасный путь"),
            "{bad}: {err}"
        );
    }

    let base = std::env::temp_dir().join(format!("conchy-zipslip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let evil_tar = base.join("evil.tar");
    fs::write(&evil_tar, build_single_entry_tar("../escape.txt", b"pwned")).unwrap();

    let out_dir = base.join("out");
    let err = extract_archive(&evil_tar, &out_dir)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Архив содержит небезопасный путь"),
        "ожидалась ошибка zip-slip, получили: {err}"
    );
    assert!(!base.join("escape.txt").exists());
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn handles_colon_in_archive_filename() {
    let base = std::env::temp_dir().join(format!("conchy-colon-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src_dir = base.join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("note.txt"), "colon-ok").unwrap();

    let archive_path = base.join("backup-10:30.tar.gz");
    create_archive(&[src_dir.join("note.txt")], &archive_path).unwrap();
    assert!(archive_path.is_file());

    let out_dir = base.join("out");
    extract_archive(&archive_path, &out_dir).unwrap();
    assert_eq!(
        fs::read_to_string(out_dir.join("note.txt")).unwrap(),
        "colon-ok"
    );
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn roundtrip_all_formats() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("папка");
    fs::create_dir_all(dir.join("пустая")).unwrap();
    fs::write(dir.join("ноль"), []).unwrap();
    let bytes = vec![42; 256 * 1024];
    fs::write(dir.join("данные"), &bytes).unwrap();
    fs::set_permissions(dir.join("данные"), fs::Permissions::from_mode(0o700)).unwrap();
    for ext in ["zip", "tar", "tar.gz", "tar.zst", "tar.bz2", "tar.xz", "7z"] {
        let path = tmp.path().join(format!("test.{ext}"));
        create_archive(&[dir.join("ноль"), dir.clone()], &path).unwrap();
        let mut names = Vec::new();
        visit_archive(&path, |entry| {
            names.push(entry.name);
            true
        })
        .unwrap();
        assert_eq!(names.len(), 4, "Состав {ext}: {names:?}");
        let out = tmp.path().join(ext);
        extract_archive(&path, &out).unwrap();
        let root = out.join("папка");
        assert!(root.join("пустая").is_dir(), "Пустая папка в {ext}");
        assert_eq!(fs::metadata(root.join("ноль")).unwrap().len(), 0);
        let file = root.join("данные");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o700,
            "Права в {ext}"
        );
        assert_eq!(fs::read(file).unwrap(), bytes);
    }
}

#[test]
fn refuses_collisions_and_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("исходный");
    fs::write(&file, "старое").unwrap();
    let path = root.join("test.zip");
    create_archive(std::slice::from_ref(&file), &path).unwrap();
    fs::write(&file, "новое").unwrap();
    assert!(create_archive(std::slice::from_ref(&file), &path).is_err());
    assert!(extract_archive(&path, root).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "новое");
    let dest = root.join("выход");
    fs::create_dir(&dest).unwrap();
    std::os::unix::fs::symlink(&file, dest.join("исходный")).unwrap();
    assert!(extract_archive(&path, &dest).is_err());
    assert!(create_archive(&[dest], &root.join("link.tar")).is_err());
    assert!(!root.join("link.tar").exists());
    assert!(create_archive(&[root.to_path_buf()], &root.join("self.tar")).is_err());
    assert_eq!(archive_stem(Path::new("...zip")), "archive");
}

#[test]
fn corrupt_gzip_does_not_publish_files() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("файл");
    fs::write(&file, "текст").unwrap();
    let archive = tmp.path().join("test.tgz");
    create_archive(&[file], &archive).unwrap();
    let mut data = fs::read(&archive).unwrap();
    data.pop();
    fs::write(&archive, data).unwrap();
    let dest = tmp.path().join("выход");
    assert!(extract_archive(&archive, &dest).is_err());
    assert!(!dest.exists());
}
