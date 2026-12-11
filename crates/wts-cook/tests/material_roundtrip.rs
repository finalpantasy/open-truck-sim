//! Every cooked material gives back what parsing its `.mat` gives.
//!
//! The engine's loader builds its materials from the cooked blobs
//! (`MaterialView::to_material`) and no longer opens `.mat` files. This reads
//! every material in a cooked cache through `Store::read_many` (the grouped
//! reads the loader uses) and compares it, field by field and bit by bit, with
//! `Material::load` on the same path in the game archives.
//!
//! Reads the local install (`WTS_GAME`, else the default Steam path) and a
//! cooked cache (`WTS_COOK`, else the default one) at test time and keeps
//! nothing from them. Skipped when either is absent.

use std::path::PathBuf;

use wts_cook::blob::MaterialView;
use wts_cook::store::{self, IndexEntry, KIND_MATERIAL, STATUS_OK};
use wts_cook::{Decoder, Reader};
use wts_formats::material::Material;
use wts_formats::vfs::Vfs;

#[test]
fn cooked_materials_equal_parsed_mat_files() {
    let game = std::env::var_os("WTS_GAME").map_or_else(|| PathBuf::from("F:/Steam/steamapps/common/American Truck Simulator"), PathBuf::from);
    let cache = std::env::var_os("WTS_COOK").map_or_else(|| wts_cook::all::cache_dir(), PathBuf::from);
    let Ok(vfs) = Vfs::open(&game) else {
        eprintln!("no game install at {}: skipped", game.display());
        return;
    };
    let Ok(store) = store::open(&store::index_path(&cache)) else {
        eprintln!("no cooked cache at {}: skipped", cache.display());
        return;
    };
    let entries: Vec<IndexEntry> = store.entries().iter().filter(|e| e.kind == KIND_MATERIAL && e.status == STATUS_OK).copied().collect();
    assert!(entries.len() > 1000, "only {} cooked materials", entries.len());
    let (mut reader, mut dec) = (Reader::new(), Decoder::new().expect("zstd decoder"));
    let (mut same, mut stale, mut differ) = (0usize, 0usize, Vec::new());
    let reads = store
        .read_many(&entries, &mut reader, |n, stored| {
            let e = &entries[n];
            let path = store.path(e).to_string();
            let cooked = store.decode(e, stored, &mut dec).ok().and_then(MaterialView::new).map(|v| v.to_material(&path));
            // A file changed or removed since the cook is the cook's business, not this test's.
            let Ok(parsed) = Material::load(&vfs, &path) else {
                stale += 1;
                return;
            };
            let equal = cooked.as_ref().is_some_and(|c| {
                c.effect == parsed.effect
                    && c.textures == parsed.textures
                    && c.attributes.len() == parsed.attributes.len()
                    && c.attributes.iter().zip(&parsed.attributes).all(|(a, b)| a.0 == b.0 && a.1.len() == b.1.len() && a.1.iter().zip(&b.1).all(|(x, y)| x.to_bits() == y.to_bits()))
            });
            if equal {
                same += 1;
            } else if differ.len() < 10 {
                differ.push(path);
            } else {
                differ.push(String::new());
            }
        })
        .expect("read the cooked materials");
    eprintln!("{} cooked materials in {reads} grouped reads: {same} equal, {stale} no longer in the archives, {} differ", entries.len(), differ.len());
    assert!(differ.is_empty(), "{} cooked materials differ from their .mat, first: {:?}", differ.len(), &differ[..differ.len().min(10)]);
    assert!(stale * 100 < entries.len(), "{stale} cooked materials are not in the archives");
}
