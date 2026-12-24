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
    let cab = dir.path().join("mod.cab");
    fs::write(&cab, b"MSCF\0\0\0\0 not really").unwrap();
    let (out, _) = run(&cab, &dir.path().join("out-cab"), None);
    let e = out.unwrap_err().to_string();
    assert!(e.contains("unsupported archive format") && e.contains("7-Zip"), "{e}");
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

// ----- tar, compressed files and split archives ---------------------------------------

/// A tar entry: type, name, link target, data.
fn tar_entry(kind: u8, name: &str, link: &str, data: &[u8]) -> Vec<u8> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    h[156] = kind;
    h[157..157 + link.len()].copy_from_slice(link.as_bytes());
    h[257..265].copy_from_slice(b"ustar\x0000");
    seal(&mut h);
    let mut out = h.to_vec();
    out.extend(data);
    out.resize(out.len().next_multiple_of(512), 0);
    out
}

/// Put the checksum in.
fn seal(header: &mut [u8]) {
    header[148..156].copy_from_slice(b"        ");
    let sum: u32 = header[..512].iter().map(|b| u32::from(*b)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

fn tar(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut out = entries.concat();
    out.resize(out.len() + 1024, 0);
    out
}

fn two_files() -> Vec<u8> {
    tar(&[tar_entry(b'5', "sub/", "", b""), tar_entry(b'0', "a.txt", "", A), tar_entry(b'0', "sub/b.txt", "", B)])
}

fn gz(data: &[u8]) -> Vec<u8> {
    let mut w = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    w.write_all(data).unwrap();
    w.finish().unwrap()
}

fn bz2(data: &[u8]) -> Vec<u8> {
    let mut w = bzip2::write::BzEncoder::new(Vec::new(), Default::default());
    w.write_all(data).unwrap();
    w.finish().unwrap()
}

fn xz(data: &[u8]) -> Vec<u8> {
    let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    w.write_all(data).unwrap();
    w.finish().unwrap()
}

fn lzma(data: &[u8]) -> Vec<u8> {
    let mut w = lzma_rust2::LzmaWriter::new_use_header(Vec::new(), &lzma_rust2::LzmaOptions::with_preset(1), None).unwrap();
    w.write_all(data).unwrap();
    w.finish().unwrap()
}

fn zst(data: &[u8]) -> Vec<u8> {
    let mut w = zstd::Encoder::new(Vec::new(), 3).unwrap();
    w.include_checksum(true).unwrap();
    w.write_all(data).unwrap();
    w.finish().unwrap()
}

/// Write `bytes` as `name` and extract it natively.
fn unpack(dir: &Path, name: &str, bytes: &[u8]) -> (Extraction, PathBuf) {
    let archive = dir.join(name);
    fs::write(&archive, bytes).unwrap();
    let dest = dir.join(format!("out-{name}"));
    let (out, asked) = run(&archive, &dest, None);
    assert_eq!(asked, 0);
    (out.unwrap_or_else(|e| panic!("{name}: {e:#}")), dest)
}

fn clean(files: usize) -> Extraction {
    Extraction { files, ..Default::default() }
}

type Pack = fn(&[u8]) -> Vec<u8>;
const PACKERS: [(&str, &str, Pack); 5] = [("gz", "tgz", gz), ("bz2", "tbz2", bz2), ("xz", "txz", xz), ("lzma", "lzma", lzma), ("zst", "zstd", zst)];

#[test]
fn tars_come_out_whole_however_compressed() {
    let dir = tempfile::tempdir().unwrap();
    let plain = two_files();
    let mut all = vec![("mod.tar".to_string(), plain.clone())];
    for (ext, short, pack) in PACKERS {
        all.push((format!("mod.tar.{ext}"), pack(&plain)));
        all.push((format!("mod.{short}"), pack(&plain)));
    }
    for (name, bytes) in all {
        let (out, dest) = unpack(dir.path(), &name, &bytes);
        assert_eq!(out, clean(2), "{name}");
        assert_eq!((read(&dest.join("a.txt")), read(&dest.join("sub/b.txt"))), (A.to_vec(), B.to_vec()), "{name}");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 2, "{name}: no .tar left");
    }
}

#[test]
fn a_single_compressed_file_comes_out_under_its_name() {
    let dir = tempfile::tempdir().unwrap();
    for (ext, _, pack) in PACKERS {
        let (out, dest) = unpack(dir.path(), &format!("Plugin.esp.{ext}"), &pack(A));
        assert_eq!(out, clean(1), "{ext}");
        assert_eq!(read(&dest.join("Plugin.esp")), A, "{ext}");
    }
    // Shorter than a tar header, and empty.
    let (out, dest) = unpack(dir.path(), "empty.txt.gz", &gz(b""));
    assert_eq!((out, read(&dest.join("empty.txt"))), (clean(1), Vec::new()));

    // gzip remembers the name; a path in it is no way out.
    for (inside, expected) in [("Real.esp", "Real.esp"), ("../../evil.esp", "evil.esp"), ("C:\\x\\evil.esp", "evil.esp"), ("..", "renamed")] {
        let mut w = flate2::GzBuilder::new().filename(inside).extra(vec![1, 2, 3]).write(Vec::new(), Default::default());
        w.write_all(B).unwrap();
        let (out, dest) = unpack(dir.path(), "renamed.gz", &w.finish().unwrap());
        assert_eq!((out, read(&dest.join(expected))), (clean(1), B.to_vec()), "{inside}");
        fs::remove_dir_all(dest).unwrap();
    }
}

/// Long names and large sizes, in GNU's way and in pax headers.
#[test]
fn tar_extensions() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("{}/{}.txt", "d".repeat(120), "n".repeat(120));
    let gnu = [tar_entry(b'L', "././@LongLink", "", format!("{long}\0").as_bytes()), tar_entry(b'0', "cut", "", A)];
    let record = |key: &str, value: &str| {
        let body = format!(" {key}={value}\n");
        // The length counts its own digits.
        let length = (1..).find(|n: &usize| n.to_string().len() + body.len() == *n).unwrap();
        format!("{length}{body}")
    };
    let pax = [tar_entry(b'x', "pax", "", (record("mtime", "1.5") + &record("path", &long)).as_bytes()), tar_entry(b'0', "cut", "", A)];
    for (name, entries) in [("gnu.tar", gnu), ("pax.tar", pax)] {
        let [extra, file] = entries;
        // The next entry has its own name again.
        let (out, dest) = unpack(dir.path(), name, &tar(&[extra, file, tar_entry(b'0', "b.txt", "", B)]));
        assert_eq!(out, clean(2), "{name}");
        assert_eq!((read(&dest.join(&long)), read(&dest.join("b.txt"))), (A.to_vec(), B.to_vec()), "{name}");
    }
    // A name split over the ustar prefix, and a size as a binary number.
    let mut split = tar_entry(b'0', "file.txt", "", A);
    split[345..353].copy_from_slice(b"deep/dir");
    split[124..136].copy_from_slice(&[&[0x80, 0, 0, 0][..], &(A.len() as u64).to_be_bytes()].concat());
    seal(&mut split);
    let (out, dest) = unpack(dir.path(), "prefix.tar", &tar(&[split]));
    assert_eq!((out, read(&dest.join("deep/dir/file.txt"))), (clean(1), A.to_vec()));
}

#[test]
fn tar_paths_and_links_stay_inside() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, b"mine").unwrap();
    let (out, dest) = unpack(
        dir.path(),
        "evil.tar",
        &tar(&[
            tar_entry(b'0', "../outside.txt", "", A),
            tar_entry(b'0', "/abs.txt", "", A),
            tar_entry(b'0', "ok/a.txt", "", A),
            // To a folder outside, and a file through it.
            tar_entry(b'2', "way", "..", b""),
            tar_entry(b'0', "way/outside.txt", "", A),
            tar_entry(b'2', "secret", "/etc/hosts", b""),
            tar_entry(b'2', "up", "../outside.txt", b""),
            tar_entry(b'1', "hard", "../outside.txt", b""),
            // Links to the archive's own files are copies of them.
            tar_entry(b'2', "ok/same.txt", "a.txt", b""),
            tar_entry(b'1', "copy.txt", "ok/a.txt", b""),
            tar_entry(b'2', "ok/later.txt", "../b.txt", b""),
            tar_entry(b'0', "b.txt", "", B),
            tar_entry(b'2', "gone", "nowhere", b""),
            tar_entry(b'3', "device", "", b""),
        ]),
    );
    assert_eq!(read(&outside), b"mine");
    let link = |kind: &str, name: &str| format!("ERROR: Cannot create {kind} link : {name}");
    assert_eq!(out.errors, [link("symbolic", "way"), link("symbolic", "secret"), link("symbolic", "up"), link("hard", "hard"), link("symbolic", "gone")]);
    assert_eq!(out.files, 6);
    for (name, data) in [("ok/same.txt", A), ("copy.txt", A), ("ok/later.txt", B), ("way/outside.txt", A)] {
        assert_eq!(read(&dest.join(name)), data, "{name}");
    }
    for e in walkdir::WalkDir::new(&dest) {
        assert!(!e.unwrap().file_type().is_symlink());
    }
    assert!(!dest.join("device").exists() && !dest.join("abs.txt").exists());
}

#[test]
fn damaged_tars_and_compressed_files() {
    let dir = tempfile::tempdir().unwrap();
    let plain = two_files();
    // Cut within the second file: the first is there.
    let cut = &plain[..512 * 4 + 10];
    let (out, dest) = unpack(dir.path(), "cut.tar", cut);
    assert_eq!(out, Extraction { files: 1, errors: vec!["Unexpected end of archive".into()], ..Default::default() });
    assert_eq!(read(&dest.join("a.txt")), A);
    // A broken header in the middle.
    let mut broken = plain.clone();
    broken[512 * 3 + 5] ^= 0xFF;
    assert_eq!(unpack(dir.path(), "header.tar", &broken).0.errors, ["Headers Error"]);
    // No end mark: old programs leave it out.
    assert_eq!(unpack(dir.path(), "open.tar", &plain[..plain.len() - 1024]).0, clean(2));
    // A size that can't be, a long name that is far too long.
    let mut huge = tar_entry(b'0', "huge.txt", "", b"");
    huge[124..136].copy_from_slice(&[&[0x80, 0, 0, 0][..], &u64::MAX.to_be_bytes()].concat());
    seal(&mut huge);
    assert_eq!(unpack(dir.path(), "huge.tar", &huge).0.errors, ["Unexpected end of archive"]);
    huge[156] = b'L';
    seal(&mut huge);
    assert_eq!(unpack(dir.path(), "name.tar", &huge).0.errors, ["Headers Error"]);
    // The checksum field as a binary number.
    let mut odd = tar_entry(b'0', "a.txt", "", A);
    odd[148] = 0xFF;
    assert_eq!(unpack(dir.path(), "odd.tar", &odd).0.errors, ["Cannot open the file as [tar] archive", "Is not archive"]);
    let sparse = tar(&[tar_entry(b'S', "holes.bin", "", A)]);
    assert_eq!(unpack(dir.path(), "sparse.tar", &sparse).0.errors, ["ERROR: Unsupported Method : holes.bin"]);
    assert_eq!(unpack(dir.path(), "junk.tar", &[b'x'; 2000]).0.errors, ["Cannot open the file as [tar] archive", "Is not archive"]);

    for (ext, _, pack) in PACKERS {
        // Not compressible, so half of it is really missing.
        let noise: Vec<u8> = (0..40_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let packed = pack(&noise);
        let (out, _) = unpack(dir.path(), &format!("cut.bin.{ext}"), &packed[..packed.len() / 2]);
        assert_eq!((out.files, &out.errors[..]), (0, &["Unexpected end of archive".to_string()][..]), "{ext}");
        let mut bad = packed.clone();
        let at = bad.len() / 2;
        bad[at..at + 8].iter_mut().for_each(|b| *b ^= 0xFF);
        let (out, _) = unpack(dir.path(), &format!("bad.bin.{ext}"), &bad);
        assert!(out.files == 0 && out.errors.len() == 1 && out.errors[0].ends_with(" : bad.bin"), "{ext}: {out:?}");
        let (out, _) = unpack(dir.path(), &format!("junk.txt.{ext}"), b"\xF7this is not an archive at all, just some text");
        assert_eq!(out.errors[1..], ["Is not archive"], "{ext}");
    }
    // The files are fine and the checksum behind them isn't.
    let mut bad = gz(&plain);
    let at = bad.len() - 8;
    bad[at] ^= 0xFF;
    let (out, _) = unpack(dir.path(), "sum.tar.gz", &bad);
    assert_eq!(out, Extraction { files: 2, errors: vec!["ERROR: CRC Failed : sum.tar".into()], ..Default::default() });
}

/// `name.7z.001`, `.002`…: the parts are read as one file.
#[test]
fn split_archives_are_read_from_their_first_part() {
    let dir = tempfile::tempdir().unwrap();
    let whole = dir.path().join("whole");
    let write = |name: &str, bytes: &[u8], parts: usize| {
        let size = bytes.len().div_ceil(parts);
        for (i, part) in bytes.chunks(size).enumerate() {
            fs::write(dir.path().join(format!("{name}.{:03}", i + 1)), part).unwrap();
        }
        dir.path().join(format!("{name}.001"))
    };
    write_7z(&whole, &[("a.txt", A), ("b.txt", B)], None, false);
    let mut archives = vec![write("mod.7z", &read(&whole), 3)];
    write_zip(&whole, &[("a.txt", A), ("b.txt", B)], None, false);
    archives.push(write("mod.zip", &read(&whole), 12));
    archives.push(write("mod.tar.gz", &gz(&tar(&[tar_entry(b'0', "a.txt", "", A), tar_entry(b'0', "b.txt", "", B)])), 2));
    for archive in &archives {
        let dest = archive.with_extension("out");
        assert_eq!(run(archive, &dest, None).0.unwrap(), clean(2), "{}", archive.display());
        assert_eq!((read(&dest.join("a.txt")), read(&dest.join("b.txt"))), (A.to_vec(), B.to_vec()));
    }
    // The last part isn't there.
    fs::remove_file(dir.path().join("mod.7z.003")).unwrap();
    let (out, _) = run(&archives[0], &dir.path().join("short"), None);
    assert_eq!(out.unwrap().errors, ["Unexpected end of archive"]);
}

#[test]
fn unpacking_a_tar_stops_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in [("a.tar", two_files()), ("a.tar.xz", xz(&two_files())), ("a.txt.gz", gz(A))] {
        let archive = dir.path().join(name);
        fs::write(&archive, bytes).unwrap();
        let looked = Cell::new(0);
        let stop = || {
            looked.set(looked.get() + 1);
            looked.get() > 1
        };
        let e = extract_using(&archive, &dir.path().join(format!("out-{name}")), &mut || bail!("no password"), &stop, None).unwrap_err();
        assert!(Cancelled::caused(&e), "{name}: {e:#}");
    }
}

/// Upstream's `knownArchiveExt`: the last extension decides.
#[test]
fn names_upstream_takes_for_archives() {
    for name in ["a.zip", "A.7Z", "b.rar", "c.tar", "c.tar.gz", "c.TGZ", "d.bz2", "e.txz", "f.lzma", "g.zst", "h.cab", "i.7z.001", "j.fomod", "k.dazip", "l.z01"] {
        assert!(is_archive_name(name), "{name}");
    }
    for name in ["zip", "a.exe", "b.esp", "c.zip.txt", ".zip", "d.002", ""] {
        assert!(!is_archive_name(name), "{name}");
    }
}
