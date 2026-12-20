use std::cell::Cell;

use super::*;

const A: &[u8] = b"first file, long enough to compress: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &[u8] = b"second file, also long enough: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// `crypted.rar` from the unrar crate's tests: `.gitignore`, password "unrar".
const CRYPTED_RAR: &str = concat!(
    "526172211a0700cf907300000d00000000000000d3d97424843200200000001200000003f38a036e2d8103471d330a00",
    "a48100002e67697469676e6f72658904ba8c930643221f3985f96f255f39cfe9212406563c124f9006cafcd962d85ff0",
    "c72332a52e6dc43d7b00400700",
);

/// `comment-hpw-password.rar` from the unrar crate's tests: encrypted
/// headers, `.gitignore`, password "password".
const HEADER_ENCRYPTED_RAR: &str = concat!(
    "526172211a0701009bf53c3321040000010f6069363a0a3be91b9556e8f0c96f70de5954f88a85edea85bb951df13f54",
    "41b447d33b7db95508ab6105fd3857be32af2917c59560faf237cbbf9a700120298307ce474ba6c7f6839949653f4187",
    "5c50052abe2ce6d026aa3a5f77ad013a5264722749927280f0a8864da3519bd956017ec2a75d5fa7574bf7c247111a7d",
    "adf33d7dd54d0bbcad4842eebf4b5e46efc501f326abcf1577f5d6ef03314336a7bcc3a36d64efc5157ee9c4a33ba989",
    "a7ed577e7d515297f3e6e77859b6f205815b16930549c26e047462de39ee9f8160603b7830d29d1a6acc9ec8a0aba9f1",
    "86071dd151a2bab7c9035f2141cabe45c73e8df81a00903d726695f12666fddc5df079728c1dbb597309f9c5635c9a27",
    "0c37c7f0b1f8d78fb0354af60250f09be61ba99389597521e095fbca8c8b59ab433aef8d83bfaa5c13347a693562c11d",
    "151ba800c38a7349b3ced5ba230f87f540da6b3cbb5866180a15866e4d57",
);

const GITIGNORE: &str = "target\nCargo.lock\n";

/// A zip of `files`, AES-256 encrypted with `password` when given.
pub(crate) fn write_zip(path: &Path, files: &[(&str, &[u8])], password: Option<&str>, stored: bool) {
    let f = File::create(path).unwrap();
    let mut w = zip::ZipWriter::new(f);
    for (name, data) in files {
        let mut opts: zip::write::SimpleFileOptions = Default::default();
        if stored {
            opts = opts.compression_method(zip::CompressionMethod::Stored);
        }
        match password {
            Some(password) => w.start_file(*name, opts.with_aes_encryption(zip::AesMode::Aes256, password)),
            None => w.start_file(*name, opts),
        }
        .unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

/// A 7z of `files` (one block each), encrypted with `password` when given.
pub(crate) fn write_7z(path: &Path, files: &[(&str, &[u8])], password: Option<&str>, encrypt_header: bool) {
    let mut w = sevenz_rust2::ArchiveWriter::create(path).unwrap();
    if let Some(password) = password {
        w.set_content_methods(vec![
            sevenz_rust2::encoder_options::AesEncoderOptions::new(password.into()).into(),
            sevenz_rust2::EncoderMethod::LZMA2.into(),
        ]);
        w.set_encrypt_header(encrypt_header);
    }
    for (name, data) in files {
        w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(*data)).unwrap();
    }
    w.finish().unwrap();
}

/// Extract natively (never with an installed 7-Zip), answering a password
/// prompt with `answer`. Returns the result and how often it asked.
fn run(archive: &Path, dest: &Path, answer: Option<&str>) -> (Result<Extraction>, usize) {
    let asked = Cell::new(0);
    let mut prompt = || {
        asked.set(asked.get() + 1);
        answer.map(String::from).ok_or_else(|| anyhow!("cancelled"))
    };
    let out = extract_using(archive, dest, &mut prompt, &|| false, None);
    (out, asked.get())
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap()
}

#[test]
fn safe_join_rejects_escapes() {
    let d = Path::new("/tmp/x");
    assert!(safe_join(d, "../evil").is_none());
    assert!(safe_join(d, "a/../../evil").is_none());
    assert!(safe_join(d, "/abs").is_none());
    assert_eq!(safe_join(d, "a\\b.txt").unwrap(), d.join("a").join("b.txt"));
    assert_eq!(safe_join(d, "./a/b").unwrap(), d.join("a").join("b"));
}

#[test]
fn zip_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("t.zip");
    write_zip(&zip_path, &[("archive/pc/mod/test.archive", b"hello")], None, false);
    assert_eq!(detect(&zip_path), ArchiveKind::Zip);
    let out = dir.path().join("out");
    assert_eq!(extract(&zip_path, &out).unwrap(), 1);
    assert_eq!(fs::read(out.join("archive/pc/mod/test.archive")).unwrap(), b"hello");
}

#[test]
fn plain_archives_ask_for_no_password() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("plain.zip");
    let sz_path = dir.path().join("plain.7z");
    write_zip(&zip_path, &[("a.txt", A), ("sub/b.txt", B)], None, false);
    write_7z(&sz_path, &[("a.txt", A), ("sub/b.txt", B)], None, false);
    for archive in [&zip_path, &sz_path] {
        let dest = dir.path().join(format!("out-{}", archive.file_name().unwrap().to_string_lossy()));
        let (out, asked) = run(archive, &dest, None);
        assert_eq!(out.unwrap(), Extraction { files: 2, errors: Vec::new(), ..Default::default() });
        assert_eq!(asked, 0);
        assert_eq!(read(&dest.join("sub/b.txt")), B);
    }
}

#[test]
fn zip_passwords_are_asked_once() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.zip");
    write_zip(&archive, &[("a.txt", A), ("b.txt", B)], Some("SECRET"), false);

    let (out, asked) = run(&archive, &dir.path().join("right"), Some("SECRET"));
    assert_eq!(out.unwrap(), Extraction { files: 2, errors: Vec::new(), ..Default::default() });
    assert_eq!(asked, 1, "asked once for the whole archive");
    assert_eq!(read(&dir.path().join("right/a.txt")), A);

    // A wrong password reads as 7-Zip says it.
    let (out, asked) = run(&archive, &dir.path().join("wrong"), Some("nope"));
    assert_eq!(
        out.unwrap().errors,
        ["ERROR: Wrong password : a.txt", "ERROR: Wrong password : b.txt"]
    );
    assert_eq!(asked, 1);

    // Cancel stops the extraction with the prompt's error.
    let (out, _) = run(&archive, &dir.path().join("cancel"), None);
    assert_eq!(out.unwrap_err().to_string(), "cancelled");

    // Without a way to ask, the plain `extract` fails.
    let err = extract(&archive, &dir.path().join("plain")).unwrap_err();
    assert!(err.to_string().contains("Password protected"), "{err:#}");
}

#[test]
fn sevenz_passwords_are_asked_once() {
    let dir = tempfile::tempdir().unwrap();
    for encrypt_header in [false, true] {
        let archive = dir.path().join(format!("locked-{encrypt_header}.7z"));
        write_7z(&archive, &[("a.txt", A), ("b.txt", B)], Some("SECRET"), encrypt_header);

        let dest = dir.path().join(format!("right-{encrypt_header}"));
        let (out, asked) = run(&archive, &dest, Some("SECRET"));
        assert_eq!(out.unwrap(), Extraction { files: 2, errors: Vec::new(), ..Default::default() }, "header encrypted: {encrypt_header}");
        assert_eq!(asked, 1);
        assert_eq!(read(&dest.join("b.txt")), B);

        let (out, asked) = run(&archive, &dir.path().join(format!("wrong-{encrypt_header}")), Some("nope"));
        let errors = out.unwrap().errors;
        assert_eq!(asked, 1);
        assert!(!errors.is_empty() && errors.iter().all(|e| e.contains("Wrong password")), "{errors:?}");

        let (out, _) = run(&archive, &dir.path().join(format!("cancel-{encrypt_header}")), None);
        assert!(out.is_err());
    }
}

#[test]
fn rar_passwords_are_asked_once() {
    let dir = tempfile::tempdir().unwrap();
    for (file, hex_bytes, password) in
        [("crypted.rar", CRYPTED_RAR, "unrar"), ("headers.rar", HEADER_ENCRYPTED_RAR, "password")]
    {
        let archive = dir.path().join(file);
        fs::write(&archive, hex::decode(hex_bytes).unwrap()).unwrap();
        let dest = dir.path().join(format!("right-{file}"));
        let (out, asked) = run(&archive, &dest, Some(password));
        assert_eq!(out.unwrap(), Extraction { files: 1, errors: Vec::new(), ..Default::default() }, "{file}");
        assert_eq!(asked, 1);
        assert_eq!(fs::read_to_string(dest.join(".gitignore")).unwrap(), GITIGNORE);

        let (out, asked) = run(&archive, &dir.path().join(format!("wrong-{file}")), Some("nope"));
        let errors = out.unwrap().errors;
        assert_eq!(asked, 1);
        assert!(errors.len() == 1 && errors[0].contains("Wrong password"), "{file}: {errors:?}");

        let (out, _) = run(&archive, &dir.path().join(format!("cancel-{file}")), None);
        assert!(out.is_err());
    }
}

#[test]
fn damaged_entries_are_reported_and_the_rest_extracted() {
    let dir = tempfile::tempdir().unwrap();
    // Stored, so the bytes of `a.txt` are in the file as they are.
    let archive = dir.path().join("crc.zip");
    write_zip(&archive, &[("a.txt", A), ("b.txt", B)], None, true);
    let mut bytes = read(&archive);
    let at = bytes.windows(A.len()).position(|w| w == A).unwrap();
    bytes[at + 3] ^= 0xFF;
    fs::write(&archive, &bytes).unwrap();
    let dest = dir.path().join("crc");
    let (out, _) = run(&archive, &dest, None);
    assert_eq!(out.unwrap(), Extraction { files: 1, errors: vec!["ERROR: CRC Failed : a.txt".into()], ..Default::default() });
    assert_eq!(read(&dest.join("b.txt")), B);

    // A damaged 7z block: the other block still comes out.
    let archive = dir.path().join("data.7z");
    write_7z(&archive, &[("a.txt", A), ("b.txt", B)], None, false);
    let mut bytes = read(&archive);
    for b in &mut bytes[32..40] {
        *b ^= 0xFF;
    }
    fs::write(&archive, &bytes).unwrap();
    let dest = dir.path().join("data");
    let (out, _) = run(&archive, &dest, None);
    let out = out.unwrap();
    assert_eq!(out.files, 1, "{out:?}");
    assert!(out.errors.len() == 1 && out.errors[0].ends_with(" : a.txt"), "{out:?}");
    assert_eq!(read(&dest.join("b.txt")), B);
}

#[test]
fn cut_short_and_foreign_archives() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("full.zip");
    write_zip(&zip_path, &[("a.txt", A), ("b.txt", B)], None, false);
    let sz_path = dir.path().join("full.7z");
    write_7z(&sz_path, &[("a.txt", A), ("b.txt", B)], None, false);
    for (full, cut) in [(&zip_path, "cut.zip"), (&sz_path, "cut.7z")] {
        let bytes = read(full);
        let archive = dir.path().join(cut);
        fs::write(&archive, &bytes[..bytes.len() / 2]).unwrap();
        let (out, _) = run(&archive, &dir.path().join(format!("out-{cut}")), None);
        assert_eq!(out.unwrap().errors, ["Unexpected end of archive"], "{cut}");
    }

    let junk = dir.path().join("junk.zip");
    fs::write(&junk, b"this is not an archive at all, just some text").unwrap();
    let (out, _) = run(&junk, &dir.path().join("out-junk"), None);
    assert_eq!(out.unwrap().errors, ["Cannot open the file as [zip] archive", "Is not archive"]);

    // Something only 7-Zip could read, and no 7-Zip.
    let tar = dir.path().join("mod.tar.gz");
    fs::write(&tar, b"\x1f\x8b not really").unwrap();
    let (out, _) = run(&tar, &dir.path().join("out-tar"), None);
    assert!(out.unwrap_err().to_string().contains("unsupported archive format"));
}

#[test]
fn seven_zip_output_becomes_error_lines() {
    let archive = Path::new("C:/downloads/trunc.7z");
    let stderr = "ERROR: trunc.7z\r\ntrunc.7z\r\nOpen ERROR: Cannot open the file as [7z] archive\r\n\r\n\r\nERRORS:\r\nUnexpected end of archive\r\n";
    assert_eq!(
        seven_zip_errors(stderr, archive),
        ["ERROR: trunc.7z", "Open ERROR: Cannot open the file as [7z] archive", "Unexpected end of archive"]
    );
}

/// The fallback to an installed 7-Zip: it is asked for the password the
/// same way (only runs where 7-Zip is installed, as Vortex bundles it).
#[test]
fn installed_seven_zip_asks_for_the_password() {
    let Some(seven_zip) = find_external_7z() else {
        eprintln!("no 7-Zip here, skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.zip");
    write_zip(&archive, &[("a.txt", A), ("b.txt", B)], Some("SECRET"), false);
    for (answer, files, errors) in [("SECRET", 2, 0), ("nope", 2, 2)] {
        let dest = dir.path().join(format!("out-{answer}"));
        let asked = Cell::new(0);
        let mut prompt = || {
            asked.set(asked.get() + 1);
            Ok(answer.to_string())
        };
        let mut passwords = Passwords { prompt: &mut prompt, value: None, stop: &|| false };
        let out = extract_with_7z_exe(&seven_zip, &archive, &dest, &mut passwords).unwrap().unwrap();
        assert_eq!(asked.get(), 1);
        assert_eq!((out.files, out.errors.len()), (files, errors), "{out:?}");
        if errors > 0 {
            assert!(out.errors.iter().all(|e| e.contains("Wrong password")), "{out:?}");
        } else {
            assert_eq!(read(&dest.join("a.txt")), A);
        }
    }
}

/// Cancelling an install doesn't wait for the rest of a large archive.
#[test]
fn unpacking_stops_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (zip, sz) = (dir.path().join("a.zip"), dir.path().join("a.7z"));
    write_zip(&zip, &[("a.txt", A), ("b.txt", B)], None, false);
    write_7z(&sz, &[("a.txt", A), ("b.txt", B)], None, false);
    for archive in [&zip, &sz] {
        let looked = Cell::new(0);
        // Says so while the second file is unpacked.
        let stop = || {
            looked.set(looked.get() + 1);
            looked.get() > 2
        };
        let dest = dir.path().join(format!("out-{}", archive.extension().unwrap().to_string_lossy()));
        let e = extract_using(archive, &dest, &mut || bail!("no password"), &stop, None).unwrap_err();
        assert!(Cancelled::caused(&e), "{e:#}");
        assert_eq!(read(&dest.join("a.txt")), A);
    }
}

/// UnRAR gives no reason when it can't write a file: with no room for it on
/// the drive it is the disk, not the archive.
#[test]
fn a_file_unrar_could_not_write_for_lack_of_space() {
    assert!(is_out_of_room(1 << 30, Some(1 << 20)));
    assert!(is_out_of_room(0, Some(0)));
    assert!(!is_out_of_room(1 << 20, Some(1 << 30)));
    assert!(!is_out_of_room(1 << 20, None), "unknown: not blamed on the disk");
    let line = write_error_line(true, &"Could not create file", "a.esp");
    let mut out = Extraction::default();
    out.write_failed(line);
    assert!(out.disk_full);
    out = Extraction::default();
    out.write_failed(write_error_line(false, &"Could not create file", "a.esp"));
    assert!(!out.disk_full);
}
