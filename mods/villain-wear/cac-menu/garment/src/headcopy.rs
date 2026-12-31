//! A private copy of a character head drawable, made from the player's own game files.
//!
//! `data/catalog-heads.tsv` (tools/headcopy/gen_head_table.py) says where each head drawable of the title's `packs.rpf`
//! is stored: per level of detail the stored zlib chunks of its virtual and physical blocks (file offset, stored size,
//! inflated size, the first bytes of the inflated bytes' SHA-256). This module reads those chunks through a reader the
//! caller gives, inflates and checks them, renames the drawable (`resource::rename`) and returns the three loose
//! `.zdd` files of the copy. Nothing of the game is shipped: the table holds offsets and checksums only.

use crate::resource::{loose_file, rename};
use crate::sha256::sha256;
use crate::util::*;

/// Levels of detail in file order: the base drawable, `+hi`, `+lo`.
pub const LEVELS: [&str; 3] = ["", "+hi", "+lo"];

/// One stored zlib chunk of `packs.rpf`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub offset: u64,
    pub stored: u32,
    pub inflated: u32,
    /// The first 8 bytes of the inflated bytes' SHA-256.
    pub check: [u8; 8],
}

/// One level of a head: its virtual and physical chunks and the block sizes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Level {
    pub virt: Vec<Chunk>,
    pub phys: Vec<Chunk>,
    pub virt_len: usize,
    pub phys_len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub name: String,
    pub levels: [Level; 3],
}

fn chunk(s: &str) -> Option<Chunk> {
    let mut w = s.split(':');
    let (offset, stored, inflated) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?, w.next()?.parse().ok()?);
    let sha = w.next()?;
    if sha.len() != 16 || w.next().is_some() {
        return None;
    }
    let mut check = [0u8; 8];
    for (i, b) in check.iter_mut().enumerate() {
        *b = u8::from_str_radix(sha.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(Chunk { offset, stored, inflated, check })
}

fn chunks(s: &str) -> Option<Vec<Chunk>> {
    let v: Option<Vec<Chunk>> = s.split(',').map(chunk).collect();
    v.filter(|v| !v.is_empty() && v.len() <= 64)
}

/// The table: a head is kept only with all three levels. Bad rows are left out and named in the warnings.
pub fn parse_table(text: &str) -> (Vec<Head>, Vec<String>) {
    let mut by_name: Vec<(String, [Option<Level>; 3])> = Vec::new();
    let mut warn = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let row = (|| {
            let level: usize = f.get(1)?.parse().ok().filter(|l| *l < 3)?;
            let lv = Level { virt: chunks(f.get(2)?)?, phys: chunks(f.get(3)?)?, virt_len: f.get(4)?.parse().ok()?, phys_len: f.get(5)?.parse().ok()? };
            Some((f.first()?.to_string(), level, lv))
        })();
        let Some((name, level, lv)) = row else {
            warn.push(format!("catalog-heads.tsv line {}: not a head row", n + 1));
            continue;
        };
        match by_name.iter_mut().find(|e| e.0 == name) {
            Some(e) => e.1[level] = Some(lv),
            None => {
                let mut l: [Option<Level>; 3] = [None, None, None];
                l[level] = Some(lv);
                by_name.push((name, l));
            }
        }
    }
    let heads = by_name
        .into_iter()
        .filter_map(|(name, l)| {
            let [a, b, c] = l;
            Some(Head { name, levels: [a?, b?, c?] })
        })
        .collect();
    (heads, warn)
}

/// The file's name for level `level` of drawable `name`: `<name>.zdd`, `<name>+hi.zdd`, `<name>+lo.zdd`.
pub fn file_name(name: &str, level: usize) -> String {
    format!("{name}{}.zdd", LEVELS[level])
}

/// Inflates and checks one chunk. `read(offset, len)`: the stored bytes of the archive.
pub fn read_chunk(c: &Chunk, read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>) -> Res<Vec<u8>> {
    let Some(stored) = read(c.offset, c.stored as usize).filter(|b| b.len() == c.stored as usize) else {
        return fail("the game file cannot be read where the head table says");
    };
    let plain = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&stored, c.inflated as usize).map_err(|_| Error("a head in the game file is not as expected".into()))?;
    if plain.len() != c.inflated as usize || sha256(&plain)[..8] != c.check {
        return fail("a head in the game file is not the version the table is for");
    }
    Ok(plain)
}

fn block(cs: &[Chunk], want: usize, read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>) -> Res<Vec<u8>> {
    let mut out = Vec::with_capacity(want);
    for c in cs {
        out.extend_from_slice(&read_chunk(c, read)?);
    }
    if out.len() != want {
        return fail("a head's block has the wrong size");
    }
    Ok(out)
}

/// The three loose files of `head` renamed `copy`: `(file name, bytes)` per level, ready to be written as they are.
pub fn copy_files(head: &Head, copy: &str, read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>) -> Res<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::with_capacity(3);
    for (i, lv) in head.levels.iter().enumerate() {
        let mut decoded = block(&lv.virt, lv.virt_len, read)?;
        decoded.extend_from_slice(&block(&lv.phys, lv.phys_len, read)?);
        rename(&mut decoded, lv.virt_len, &head.name, copy)?;
        out.push((file_name(copy, i), loose_file(&decoded, lv.virt_len)?));
    }
    Ok(out)
}

/// The drawable name of the private copy of head `original`: lower case, one per original.
pub fn copy_name(original: &str) -> String {
    format!("vwhead_{}", &format!("{:016x}", name64(original))[..12])
}

/// The kit folder of that copy (3..24 of a-z0-9: `store` lists folders by this shape).
pub fn kit_name(original: &str) -> String {
    format!("h{}", &format!("{:016x}", name64(&copy_name(original)))[..10])
}

/// Writes a kit folder under `garments` (`villain-wear-garments/`) as the Garment Studio does: whole in a temporary
/// folder, read back, then renamed into place; refused when the folder exists.
pub fn write_folder(garments: &std::path::Path, kit: &str, files: &KitFolder) -> Res<std::path::PathBuf> {
    let dir = garments.join(kit);
    if dir.exists() {
        return fail("this head copy is already made");
    }
    let tmp = garments.join(format!(".{kit}.tmp"));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|_| Error("the head copy folder could not be made".into()))?;
    for (name, data) in files {
        std::fs::write(tmp.join(name), data).map_err(|_| Error("a head copy file could not be written".into()))?;
    }
    for (name, data) in files {
        if std::fs::read(tmp.join(name)).map_err(|_| Error("a head copy file cannot be read back".into()))? != *data {
            let _ = std::fs::remove_dir_all(&tmp);
            return fail("a head copy file was damaged while writing");
        }
    }
    std::fs::rename(&tmp, &dir).map_err(|_| Error("the head copy folder could not be put in place".into()))?;
    Ok(dir)
}

/// Whether a kit folder is a head copy (its name is `kit_name`'s shape; the Garment Studio's are `g...`).
pub fn is_head_kit(kit: &str) -> bool {
    kit.len() == 11 && kit.starts_with('h') && kit.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// A kit folder: file name and bytes.
pub type KitFolder = Vec<(String, Vec<u8>)>;

/// The kit folder (`villain-wear-garments/<kit_name>/`) of the private copy of `head`: the three loose drawables,
/// `additem.txt` (a wardrobe item made from `donor`, the head item that names the original drawable, worn on body `sex`:
/// 1 Jason, 2 Lucia), `copies.tsv` (the copy's registry rows) and a `manifest.txt` line. The same folder the Garment
/// Studio writes, so the title registers it and the item is built by the one path.
pub fn head_kit(head: &Head, donor: u32, sex: i32, read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>) -> Res<(String, KitFolder)> {
    let copy = copy_name(&head.name);
    let kit = kit_name(&head.name);
    let files = copy_files(head, &copy, read)?;
    let mut additem = format!("item {kit}\nlabel Head copy {}\nkit {:08x} {copy}\ndonor {donor:08x}\nsex {sex}\n", &copy[7..], cac_body_pure::freeform_assets::joaat(&copy));
    let mut rows = String::new();
    for (i, (name, data)) in files.iter().enumerate() {
        additem += &format!("file {name} {}\n", data.len());
        let tag = LEVELS[i];
        let sfx = if i == 0 { "-" } else { tag };
        let sha = crate::sha256::to_hex(&sha256(data));
        rows += &format!("{copy}\t{sfx}\t{}\t{:016x}\t{:016x}\t{sha}\n", head.name, name64(&format!("{copy}{tag}")), name64(&format!("{}{tag}", head.name)));
    }
    additem += &format!("map {:016x} {copy} {:016x}\nend\n", name64(&head.name), name64(&copy));
    let mut out = files;
    out.push(("additem.txt".into(), additem.into_bytes()));
    out.push(("copies.tsv".into(), rows.into_bytes()));
    out.push(("manifest.txt".into(), format!("head copy of {}\n", head.name).into_bytes()));
    Ok((kit, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::tests::fixture_level;

    #[test]
    fn a_table_row_per_level_makes_a_head_and_a_head_missing_a_level_is_left_out() {
        let c = "100:10:20:00112233445566ff";
        let row = |name: &str, lvl: u8| format!("{name}\t{lvl}\t{c}\t{c},{c}\t20\t40\n");
        let t = format!("# x\n{}{}{}{}{}garbage\n", row("a", 0), row("a", 1), row("a", 2), row("b", 0), row("b", 2));
        let (heads, warn) = parse_table(&t);
        assert_eq!(heads.len(), 1, "b has no +hi");
        assert_eq!(heads[0].name, "a");
        assert_eq!((heads[0].levels[2].phys.len(), heads[0].levels[0].virt[0].check[7]), (2, 0xff));
        assert_eq!(warn.len(), 1);
    }

    #[test]
    fn a_head_kit_names_its_copy_by_one_hash_and_maps_the_original_to_it() {
        let c = "100:10:20:00112233445566ff";
        let row = |lvl: u8| format!("neck_head_fr1_x\t{lvl}\t{c}\t{c}\t20\t40\n");
        let (heads, _) = parse_table(&format!("{}{}{}", row(0), row(1), row(2)));
        // the stored bytes are not a stream: the kit is refused, nothing is written half
        let mut none = |_: u64, _: usize| None;
        assert!(head_kit(&heads[0], 0x1234, 2, &mut none).is_err());
        let (name, kit) = (copy_name("neck_head_fr1_x"), kit_name("neck_head_fr1_x"));
        assert!(name.starts_with("vwhead_") && name.len() == 19, "{name}");
        assert!(kit.len() >= 3 && kit.len() <= 24 && kit.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()), "{kit}");
        assert_ne!(copy_name("a"), copy_name("b"));
    }

    /// Writes the kit of a real head from the player's own `packs.rpf` (test tool, run by hand with
    /// `cargo test -p cac-garment --lib -- --ignored write_a_real_head_kit` and HEADKIT_PACKS, HEADKIT_TABLE,
    /// HEADKIT_HEAD, HEADKIT_DONOR (hex), HEADKIT_SEX, HEADKIT_OUT).
    #[test]
    #[ignore]
    fn write_a_real_head_kit() {
        use std::io::{Read, Seek};
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} not set"));
        let (heads, warn) = parse_table(&std::fs::read_to_string(env("HEADKIT_TABLE")).unwrap());
        assert!(warn.is_empty(), "{warn:?}");
        let head = heads.iter().find(|h| h.name == env("HEADKIT_HEAD")).expect("head not in the table");
        let mut f = std::fs::File::open(env("HEADKIT_PACKS")).unwrap();
        let mut read = |off: u64, len: usize| {
            let mut b = vec![0u8; len];
            f.seek(std::io::SeekFrom::Start(off)).ok()?;
            f.read_exact(&mut b).ok()?;
            Some(b)
        };
        let (kit, files) = head_kit(head, u32::from_str_radix(&env("HEADKIT_DONOR"), 16).unwrap(), env("HEADKIT_SEX").parse().unwrap(), &mut read).unwrap();
        let out = std::path::PathBuf::from(env("HEADKIT_OUT"));
        std::fs::create_dir_all(&out).unwrap();
        let dir = write_folder(&out, &kit, &files).unwrap();
        eprintln!("wrote {} ({} files)", dir.display(), files.len());
    }

    #[test]
    fn a_chunk_that_is_not_what_the_table_says_is_refused() {
        let plain = vec![7u8; 100];
        let stored = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6);
        let good = Chunk { offset: 5, stored: stored.len() as u32, inflated: 100, check: sha256(&plain)[..8].try_into().unwrap() };
        let mut archive = vec![0u8; 5];
        archive.extend_from_slice(&stored);
        let mut read = |o: u64, n: usize| archive.get(o as usize..o as usize + n).map(<[u8]>::to_vec);
        assert_eq!(read_chunk(&good, &mut read).unwrap(), plain);
        assert!(read_chunk(&Chunk { check: [0; 8], ..good }, &mut read).is_err(), "another version of the file");
        assert!(read_chunk(&Chunk { offset: 6, ..good }, &mut read).is_err(), "bytes that are not a stream");
        assert!(read_chunk(&Chunk { stored: 5000, ..good }, &mut read).is_err(), "past the end");
    }

    /// The copy of a real head (exported outside the repo, see `resource::tests::fixture`) keeps its levels and meshes
    /// and carries the new name once. Skips when the fixtures are absent.
    #[test]
    fn a_renamed_real_head_decodes_and_keeps_its_meshes() {
        const NAME: &str = "player_story000_00_head_fr1_lat_000_m";
        let mut ran = 0;
        for level in 0..3 {
            let Some((dec, virt)) = fixture_level(NAME, level) else {
                eprintln!("SKIP {NAME}: no fixtures in ~/vw-wt/garment-fixtures");
                return;
            };
            let mut copy = dec.clone();
            rename(&mut copy, virt, NAME, "vw_headcopy_test").unwrap();
            let file = loose_file(&copy, virt).unwrap();
            assert_eq!(&file[..4], b"RSC8");
            let (a, b) = (crate::resource::Drawable::new(&dec, virt, NAME).unwrap(), crate::resource::Drawable::new(&copy, virt, "vw_headcopy_test").unwrap());
            assert_eq!(a.geos.len(), b.geos.len());
            for gi in 0..a.geos.len() {
                let (x, y) = (a.geometry(gi).unwrap(), b.geometry(gi).unwrap());
                assert_eq!((x.pos, x.tris), (y.pos, y.tris), "level {level} geometry {gi}");
            }
            assert_eq!(copy.iter().zip(&dec).filter(|(p, q)| p != q).count() <= 4, true, "only the name hash changed");
            ran += 1;
        }
        assert_eq!(ran, 3);
    }
}
