//! One array of the lane graph: built in memory, or a slice of the cache
//! file mapped read-only (`cache::load`). A mapped array is file-backed, not
//! private memory: the 473 MiB graph read into the heap was 0.46 GB of the
//! process's private bytes (docs/process.md, 2026-12-08). Changing a mapped
//! array copies it into memory first.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use bytemuck::Pod;
use memmap2::Mmap;

pub struct Table<T> {
    data: Data<T>,
}

enum Data<T> {
    Owned(Vec<T>),
    /// `len` elements at byte `at` of the map; `at` is a multiple of `T`'s alignment.
    Mapped { map: Arc<Mmap>, at: usize, len: usize },
}

impl<T: Pod> Table<T> {
    /// `len` elements at byte `at` of `map`, or `None` when they do not fit or are misaligned.
    pub fn mapped(map: &Arc<Mmap>, at: usize, len: usize) -> Option<Self> {
        let bytes = len.checked_mul(std::mem::size_of::<T>())?;
        let slice = map.get(at..at.checked_add(bytes)?)?;
        bytemuck::try_cast_slice::<u8, T>(slice).ok()?;
        Some(Table { data: Data::Mapped { map: map.clone(), at, len } })
    }

    /// The array as a `Vec`, copied out of the map the first time.
    pub fn to_mut(&mut self) -> &mut Vec<T> {
        if let Data::Mapped { .. } = self.data {
            self.data = Data::Owned(self.deref().to_vec());
        }
        match &mut self.data {
            Data::Owned(v) => v,
            Data::Mapped { .. } => unreachable!("copied above"),
        }
    }

    /// True when the array is a slice of the cache file.
    pub fn is_mapped(&self) -> bool {
        matches!(self.data, Data::Mapped { .. })
    }
}

impl<T: Pod> Deref for Table<T> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        match &self.data {
            Data::Owned(v) => v,
            Data::Mapped { map, at, len } => bytemuck::cast_slice(&map[*at..*at + *len * std::mem::size_of::<T>()]),
        }
    }
}

impl<T: Pod> DerefMut for Table<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        self.to_mut()
    }
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Table { data: Data::Owned(Vec::new()) }
    }
}

impl<T> From<Vec<T>> for Table<T> {
    fn from(v: Vec<T>) -> Self {
        Table { data: Data::Owned(v) }
    }
}

impl<T: Pod> Clone for Table<T> {
    fn clone(&self) -> Self {
        match &self.data {
            Data::Owned(v) => Table { data: Data::Owned(v.clone()) },
            Data::Mapped { map, at, len } => Table { data: Data::Mapped { map: map.clone(), at: *at, len: *len } },
        }
    }
}

impl<T: Pod + std::fmt::Debug> std::fmt::Debug for Table<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T> FromIterator<T> for Table<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Table { data: Data::Owned(iter.into_iter().collect()) }
    }
}

impl<'a, T: Pod> IntoIterator for &'a Table<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_reads_and_copies_on_write() {
        let dir = std::env::temp_dir().join(format!("wts-nav-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.bin");
        let mut bytes = vec![0u8; 8];
        bytes.extend(bytemuck::cast_slice::<u32, u8>(&[7, 8, 9]));
        std::fs::write(&path, &bytes).unwrap();
        let map = Arc::new(unsafe { Mmap::map(&std::fs::File::open(&path).unwrap()).unwrap() });
        let mut t = Table::<u32>::mapped(&map, 8, 3).unwrap();
        assert!(t.is_mapped());
        assert_eq!(&t[..], &[7, 8, 9]);
        assert!(Table::<u32>::mapped(&map, 9, 3).is_none(), "misaligned or past the end");
        t.to_mut().push(10);
        assert!(!t.is_mapped());
        assert_eq!(&t[..], &[7, 8, 9, 10]);
        drop(map);
        drop(t);
        std::fs::remove_dir_all(&dir).ok();
    }
}
