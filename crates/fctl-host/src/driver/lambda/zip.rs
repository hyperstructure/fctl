//! Just enough of the ZIP format for the archive Lambda builds an image
//! from: a `Dockerfile` and the files it copies, deflated, with their Unix
//! modes. No ZIP64: the archive stays well under 4 GiB.

use flate2::Compression;
use flate2::write::DeflateEncoder;
use std::io::Write;

/// A file to put in the archive.
pub struct Entry<'a> {
    pub name: &'a str,
    pub mode: u32,
    pub data: &'a [u8],
}

/// January 1st, 1980: the first day ZIP's MS-DOS dates have.
const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = (1 << 5) | 1;

/// The archive of `entries`, in their order.
pub fn write(entries: &[Entry<'_>]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let mut crc = flate2::Crc::new();
        crc.update(e.data);
        let mut deflate = DeflateEncoder::new(Vec::new(), Compression::default());
        deflate.write_all(e.data)?;
        let packed = deflate.finish()?;
        let (size, packed_size) = (len32(e.data.len())?, len32(packed.len())?);
        let name_len = u16::try_from(e.name.len()).map_err(|_| too_big())?;
        let offset = len32(out.len())?;
        // The local header, then the data.
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&DOS_TIME.to_le_bytes());
        out.extend_from_slice(&DOS_DATE.to_le_bytes());
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&packed_size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(e.name.as_bytes());
        out.extend_from_slice(&packed);
        // Its entry in the central directory: made on Unix, so that the
        // mode in its external attributes counts.
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&DOS_TIME.to_le_bytes());
        central.extend_from_slice(&DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.sum().to_le_bytes());
        central.extend_from_slice(&packed_size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&((0o100_000 | e.mode) << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(e.name.as_bytes());
    }
    let count = u16::try_from(entries.len()).map_err(|_| too_big())?;
    let (central_at, central_len) = (len32(out.len())?, len32(central.len())?);
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&central_len.to_le_bytes());
    out.extend_from_slice(&central_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

fn too_big() -> std::io::Error {
    std::io::Error::other("too big for a ZIP archive without ZIP64")
}

fn len32(n: usize) -> std::io::Result<u32> {
    u32::try_from(n).map_err(|_| too_big())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unzip_reads_what_it_writes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let zip = dir.path().join("app.zip");
        let binary: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(
            &zip,
            write(&[
                Entry {
                    name: "Dockerfile",
                    mode: 0o644,
                    data: b"FROM scratch\n",
                },
                Entry {
                    name: "fctl-agent",
                    mode: 0o755,
                    data: &binary,
                },
            ])?,
        )?;
        // Python's zipfile reads ZIP archives as unzip does; it's in every
        // image the tests run in.
        let out = std::process::Command::new("python3")
            .args(["-I", "-c"])
            .arg(
                "import sys, zipfile\n\
                 z = zipfile.ZipFile(sys.argv[1])\n\
                 assert z.testzip() is None\n\
                 for i in z.infolist(): print(i.filename, oct(i.external_attr >> 16), i.file_size)\n\
                 print(z.read('Dockerfile').decode().strip())",
            )
            .arg(&zip)
            .output();
        let Ok(out) = out else {
            // No Python here: nothing to compare with.
            return Ok(());
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "Dockerfile 0o100644 13\nfctl-agent 0o100755 200000\nFROM scratch\n"
        );
        Ok(())
    }
}
