//! Minimal POSIX ustar writer for the staged bundle: regular files only, explicit member names, written
//! from bytes already in memory, so that nothing on disk can add, follow or swap a member while the
//! archive is built. Extracted by `%SystemRoot%\System32\tar.exe` on the elevated side.

/// Largest member size the 11-digit octal size field can hold.
const MAX_SIZE: u64 = 0o77_777_777_777;

/// Whether `name` is an acceptable member name: relative, at most 100 bytes, letters, digits and
/// `._-` in `/`-separated parts, no empty, `.` or `..` part.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn octal(field: &mut [u8], value: u64) {
    let digits = format!("{value:0width$o}", width = field.len() - 1);
    field[..digits.len()].copy_from_slice(digits.as_bytes());
    field[digits.len()] = 0;
}

/// A ustar archive holding exactly `members` (name, content), in order.
pub fn archive(members: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for (name, data) in members {
        if !valid_name(name) {
            return Err(format!("invalid archive member name {name:?}"));
        }
        let size = data.len() as u64;
        if size > MAX_SIZE {
            return Err(format!("{name} is too large for the archive"));
        }
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut header[100..108], 0o644);
        octal(&mut header[108..116], 0);
        octal(&mut header[116..124], 0);
        octal(&mut header[124..136], size);
        octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let checksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(checksum.as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend_from_slice(&[0u8; 1024]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn member_names_are_restricted() {
        assert!(valid_name("step.ps1"));
        assert!(valid_name("payload/perfy-collector.exe"));
        for bad in [
            "",
            "/abs",
            "a//b",
            "../x",
            "payload/..",
            "a b",
            "a\\b",
            "caf\u{e9}",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(archive(&[("../evil", b"x")]).is_err());
    }

    /// Windows' own tar.exe lists and extracts exactly the members written, byte for byte.
    #[test]
    fn system_tar_reads_the_archive() {
        let dir = std::env::temp_dir().join(format!("perfy-ustar-{}", std::process::id()));
        let out = dir.join("out");
        std::fs::create_dir_all(&out).expect("create");
        let big: Vec<u8> = (0..1500u32).map(|i| (i % 251) as u8).collect();
        let members: [(&str, &[u8]); 3] = [
            ("step.ps1", b"Write-Output 1\r\n"),
            ("payload/data.bin", &big),
            ("empty.txt", b""),
        ];
        let tar = archive(&members).expect("archive");
        assert_eq!(tar.len() % 512, 0);
        let file = dir.join("bundle.tar");
        std::fs::write(&file, &tar).expect("write");
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let tar_exe = std::path::Path::new(&system)
            .join("System32")
            .join("tar.exe");
        let listed = Command::new(&tar_exe)
            .arg("-tf")
            .arg(&file)
            .output()
            .expect("tar -t");
        assert!(listed.status.success());
        let names: Vec<String> = String::from_utf8_lossy(&listed.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(names, ["step.ps1", "payload/data.bin", "empty.txt"]);
        let extracted = Command::new(&tar_exe)
            .arg("-xf")
            .arg(&file)
            .arg("-C")
            .arg(&out)
            .status()
            .expect("tar -x");
        assert!(extracted.success());
        for (name, data) in members {
            assert_eq!(std::fs::read(out.join(name)).expect("read"), data, "{name}");
        }
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
