//! CurseForge uses MurmurHash2 over the file with four whitespace bytes removed.
//! The seed depends on the filtered length, so count first and stream a second pass.
use super::*;
use std::io::Seek;

fn keep(b: u8) -> bool {
    !matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn calculate(file: &mut (impl Read + Seek), src: &Source, stop: &AtomicBool) -> Result<u32> {
    const M: u32 = 0x5bd1_e995;
    let mut buf = [0; 65536];
    let mut hash = 0u32;
    let mut digest = sha1::Sha1::new();
    let mut size = 0;
    loop {
        check(stop)?;
        let n = file.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > src.size {
            return Err("Source changed".into());
        }
        digest.update(&buf[..n]);
        hash = hash
            .checked_add(buf[..n].iter().filter(|&&b| keep(b)).count() as u32)
            .ok_or("File too large")?;
    }
    if size != src.size || hex::encode(digest.finalize()) != src.sha1 {
        return Err("Source changed".into());
    }
    hash ^= 1;
    file.rewind().map_err(err)?;
    let mut word = 0u32;
    let mut bits = 0;
    let mut input = file.take(size);
    loop {
        check(stop)?;
        let n = input.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        for &byte in &buf[..n] {
            if !keep(byte) {
                continue;
            }
            word |= (byte as u32) << bits;
            bits += 8;
            if bits == 32 {
                let k = word.wrapping_mul(M);
                hash = hash.wrapping_mul(M) ^ (k ^ (k >> 24)).wrapping_mul(M);
                word = 0;
                bits = 0;
            }
        }
    }
    if input.limit() != 0 {
        return Err("Source changed".into());
    }
    if bits != 0 {
        hash = (hash ^ word).wrapping_mul(M);
    }
    hash = (hash ^ (hash >> 13)).wrapping_mul(M);
    Ok(hash ^ (hash >> 15))
}

#[derive(Default)]
pub(super) struct Fingerprints<'a> {
    // Only fresh scans can provide a root. Never open a path taken from a saved report.
    pub root: Option<&'a Path>,
    pub values: BTreeMap<String, u32>,
}

impl Fingerprints<'_> {
    pub fn get(&mut self, src: &Source, stop: &AtomicBool) -> Result<Option<u32>> {
        if let Some(value) = self.values.get(&src.sha512) {
            return Ok(Some(*value));
        }
        let Some(root) = self.root else {
            return Ok(None);
        };
        if src.size == 0 || src.size > 2 * 1024 * 1024 * 1024 {
            return Ok(None);
        }
        let path = root.join(&src.path);
        if !directory(root)?
            || !directory(&root.join(src.kind()))?
            || !fs::symlink_metadata(&path).map_err(err)?.is_file()
        {
            return Err("Unsafe source path".into());
        }
        let value = calculate(&mut fs::File::open(path).map_err(err)?, src, stop)?;
        self.values.insert(src.sha512.clone(), value);
        Ok(Some(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_only_cf_whitespace_across_buffer_boundaries() {
        let run = |data: &[u8]| {
            let src = Source {
                path: "mods/x.jar".into(),
                sha512: String::new(),
                size: data.len() as u64,
                sha1: hex::encode(sha1::Sha1::digest(data)),
                recorded: None,
                missing: false,
                folder: false,
            };
            calculate(
                &mut std::io::Cursor::new(data),
                &src,
                &AtomicBool::new(false),
            )
            .unwrap()
        };
        let mut data = vec![b' '; 65534];
        data.extend_from_slice(b"ab\tc\r\nd123");
        assert_eq!(run(&data), run(b"abcd123"));
        assert_ne!(run(&data), run(b"abcd\x0b123"));
    }
}
