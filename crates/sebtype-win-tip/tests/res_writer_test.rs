// Verifies the pure-Rust Win32 .res resource generator produces valid 32-bit .res streams
// containing all expected RT_ICON, RT_GROUP_ICON, and RT_RCDATA records from pc/icons and
// windows/data/sebtype-logo.png. Apache-2.0, SebType.

use std::collections::HashMap;
use std::path::PathBuf;

use sebtype_win_tip::res_writer::{ResWriter, RT_GROUP_ICON, RT_ICON, RT_RCDATA};
use sebtype_win_tip::resource::{ICON_SIZES, IDI_EN, IDR_PIG, SEBTYPE_ICONS};

struct ParsedRecord<'a> {
    res_type: u16,
    res_id: u16,
    data: &'a [u8],
}

fn parse_res(bytes: &[u8]) -> Vec<ParsedRecord<'_>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < bytes.len() {
        assert!(off + 32 <= bytes.len(), "truncated header at {off}");
        let data_size = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        let header_size = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        assert_eq!(header_size, 32, "expected 32-byte ordinal header");
        assert_eq!(
            u16::from_le_bytes(bytes[off + 8..off + 10].try_into().unwrap()),
            0xFFFF
        );
        let res_type = u16::from_le_bytes(bytes[off + 10..off + 12].try_into().unwrap());
        assert_eq!(
            u16::from_le_bytes(bytes[off + 12..off + 14].try_into().unwrap()),
            0xFFFF
        );
        let res_id = u16::from_le_bytes(bytes[off + 14..off + 16].try_into().unwrap());
        let data_start = off + header_size;
        let data_end = data_start + data_size;
        assert!(data_end <= bytes.len(), "truncated data at {off}");
        out.push(ParsedRecord {
            res_type,
            res_id,
            data: &bytes[data_start..data_end],
        });
        let padded = (data_size + 3) & !3;
        off = data_start + padded;
    }
    out
}

#[test]
fn res_writer_builds_sebtype_and_en_resources() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let icons_dir = repo_root.join("pc/icons");
    let pig_path = repo_root.join("windows/data/sebtype-logo.png");
    let pig_bytes = std::fs::read(&pig_path).expect("read sebtype-logo.png");
    assert!(pig_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Build sebtype.res
    let mut w = ResWriter::new();
    for &(id, name) in SEBTYPE_ICONS {
        let mut owned: Vec<(u32, Vec<u8>)> = Vec::new();
        for &sz in ICON_SIZES {
            let p = icons_dir.join(sz.to_string()).join(format!("{name}.png"));
            let data = std::fs::read(&p).unwrap_or_else(|e| panic!("missing {}: {e}", p.display()));
            assert!(data.starts_with(b"\x89PNG\r\n\x1a\n"));
            owned.push((sz, data));
        }
        let slices: Vec<(u32, &[u8])> = owned.iter().map(|(s, d)| (*s, d.as_slice())).collect();
        w.add_icon_group(id, &slices);
    }
    w.add_rcdata(IDR_PIG, &pig_bytes);
    let res_bytes = w.into_bytes();
    assert_eq!(res_bytes.len() % 4, 0);

    let recs = parse_res(&res_bytes);
    // First record is the 32-byte null header
    assert_eq!(recs[0].res_type, 0);
    assert_eq!(recs[0].res_id, 0);
    assert!(recs[0].data.is_empty());

    let mut icons_by_id: HashMap<u16, &[u8]> = HashMap::new();
    let mut groups_by_id: HashMap<u16, &[u8]> = HashMap::new();
    let mut rcdata_by_id: HashMap<u16, &[u8]> = HashMap::new();
    for rec in &recs[1..] {
        match rec.res_type {
            RT_ICON => {
                assert!(icons_by_id.insert(rec.res_id, rec.data).is_none());
            }
            RT_GROUP_ICON => {
                assert!(groups_by_id.insert(rec.res_id, rec.data).is_none());
            }
            RT_RCDATA => {
                assert!(rcdata_by_id.insert(rec.res_id, rec.data).is_none());
            }
            other => panic!("unexpected resource type {other}"),
        }
    }

    assert_eq!(groups_by_id.len(), SEBTYPE_ICONS.len());
    assert_eq!(icons_by_id.len(), SEBTYPE_ICONS.len() * ICON_SIZES.len());
    assert_eq!(
        rcdata_by_id.get(&IDR_PIG).copied(),
        Some(pig_bytes.as_slice())
    );

    // Verify each RT_GROUP_ICON points to valid PNG RT_ICON entries at every expected size.
    for &(group_id, _) in SEBTYPE_ICONS {
        let dir = groups_by_id[&group_id];
        assert_eq!(u16::from_le_bytes(dir[0..2].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes(dir[2..4].try_into().unwrap()), 1);
        let count = u16::from_le_bytes(dir[4..6].try_into().unwrap()) as usize;
        assert_eq!(count, ICON_SIZES.len());
        assert_eq!(dir.len(), 6 + 14 * count);
        for (i, &sz) in ICON_SIZES.iter().enumerate() {
            let e = &dir[6 + 14 * i..6 + 14 * (i + 1)];
            assert_eq!(e[0], sz as u8);
            assert_eq!(e[1], sz as u8);
            let bytes_in_res = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
            let icon_id = u16::from_le_bytes(e[12..14].try_into().unwrap());
            let png = icons_by_id[&icon_id];
            assert_eq!(png.len(), bytes_in_res);
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        }
    }

    // Build sebtype-en.res
    let mut en = ResWriter::new();
    let en_owned: Vec<(u32, Vec<u8>)> = ICON_SIZES
        .iter()
        .map(|&sz| {
            let p = icons_dir.join(sz.to_string()).join("en.png");
            (sz, std::fs::read(&p).unwrap())
        })
        .collect();
    let en_slices: Vec<(u32, &[u8])> = en_owned.iter().map(|(s, d)| (*s, d.as_slice())).collect();
    en.add_icon_group(IDI_EN, &en_slices);
    let en_bytes = en.into_bytes();
    let en_recs = parse_res(&en_bytes);
    assert_eq!(en_recs.len(), 1 + ICON_SIZES.len() + 1);
    assert_eq!(en_recs.last().unwrap().res_type, RT_GROUP_ICON);
    assert_eq!(en_recs.last().unwrap().res_id, IDI_EN);
}
