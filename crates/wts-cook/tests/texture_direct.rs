//! `Decoder::decode_texture` gives exactly the texture that `Decoder::decode` plus `TextureView` gives.
//!
//! Reads every texture of the player's cooked cache (`WTS_COOK`, else the default one) through `Store::read_many`
//! at test time and keeps nothing. Skipped when the cache is absent.

use std::path::PathBuf;

use wts_cook::blob::TextureView;
use wts_cook::store::{self, CODEC_TEX, IndexEntry, KIND_TEXTURE, STATUS_OK};
use wts_cook::{Decoder, Reader};

#[test]
fn direct_texture_equals_blob_texture() {
    let cache = std::env::var_os("WTS_COOK").map_or_else(|| PathBuf::from("A:/dev/cache/wts-cook-3002"), PathBuf::from);
    let Ok(store) = store::open(&store::index_path(&cache)) else {
        eprintln!("no cooked cache at {}: skipped", cache.display());
        return;
    };
    let entries: Vec<IndexEntry> = store.entries().iter().filter(|e| e.kind == KIND_TEXTURE && e.status == STATUS_OK && e.codec == CODEC_TEX).copied().collect();
    assert!(entries.len() > 100, "only {} shuffled textures", entries.len());
    let (mut reader, mut dec) = (Reader::new(), Decoder::new().expect("zstd decoder"));
    let (mut same, mut bad, mut bytes) = (0usize, Vec::new(), 0usize);
    store
        .read_many(&entries, &mut reader, |n, stored| {
            let e = &entries[n];
            let direct = dec.decode_texture(stored, e.raw_len as usize).ok();
            let blob = store.decode(e, stored, &mut dec).ok().and_then(TextureView::new).map(|v| (v.header.width, v.header.height, v.format(), v.srgb(), v.repeat(), (0..v.header.mip_count as usize).map(|l| v.mip(l).to_vec()).collect::<Vec<_>>()));
            let equal = match (&direct, &blob) {
                (Some(d), Some(b)) => (d.width, d.height, Some(d.format), d.srgb, d.repeat, &d.mips) == (b.0, b.1, b.2, b.3, b.4, &b.5),
                _ => false,
            };
            if equal {
                same += 1;
                bytes += direct.map_or(0, |d| d.mips.iter().map(Vec::len).sum());
            } else {
                bad.push(store.path(e).to_string());
            }
        })
        .expect("read");
    eprintln!("{same} textures equal, {bytes} mip bytes, {} differ", bad.len());
    assert!(bad.is_empty(), "differ: {:?}", &bad[..bad.len().min(10)]);
}
