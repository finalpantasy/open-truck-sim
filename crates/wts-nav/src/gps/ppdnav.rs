//! The navigation-node table of a prefab descriptor (`.ppd`), read from the raw bytes.
//!
//! Spec `gps-complete.md` 2.5 and 12 item 8: the header holds the nav-node count at 0x2c (the 11th
//! count word) and the table offset at 0x5c (the 12th offset word); records are 0xBC bytes, byte 3 is
//! the connection count k, then k of 8 connection slots of 23 bytes each. A connection holds the
//! neighbour nav index (u16), the length (f32, record offset +6 for the first slot), the number of
//! curves in its chain (u8) and up to 8 curve indices (u16). Byte 0 of a record is the node kind
//! (0 = one of the prefab's control nodes, 1 = the end of a navigation curve) and bytes 1-2 the index
//! of that control node or curve. Field layout checked against the stock data (`wts-nav gps navtable`
//! and the tests below); the field list agrees with the public prefab-descriptor field names
//! (SCS modding wiki, `docs/formats/prefab-descriptor.md`).

/// Size of one nav-node record.
pub const RECORD: usize = 0xBC;
/// Size of one connection slot.
pub const CONNECTION: usize = 23;
/// Connection slots per record.
pub const SLOTS: usize = 8;
/// Curve indices per connection.
pub const CHAIN: usize = 8;

/// One connection of a nav node: to another nav node, with its stored length and curve chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    pub to: u16,
    pub length: f32,
    pub curves: Vec<u16>,
}

/// One nav-node record.
#[derive(Debug, Clone, PartialEq)]
pub struct NavNode {
    /// 0: a control node of the prefab (`index` = descriptor node), 1: a curve end (`index` = curve).
    pub kind: u8,
    pub index: u16,
    pub connections: Vec<Connection>,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn f32_at(b: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Nav-node count and table offset from the header.
pub fn header(b: &[u8]) -> Option<(usize, usize)> {
    Some((u32_at(b, 0x2c)? as usize, u32_at(b, 0x5c)? as usize))
}

/// The raw bytes of record `i`.
pub fn record(b: &[u8], i: usize) -> Option<&[u8]> {
    let (n, at) = header(b)?;
    if i >= n {
        return None;
    }
    b.get(at + i * RECORD..at + (i + 1) * RECORD)
}

/// Parses one record.
pub fn parse_record(r: &[u8]) -> Option<NavNode> {
    if r.len() < RECORD {
        return None;
    }
    let k = usize::from(r[3]).min(SLOTS);
    let mut connections = Vec::with_capacity(k);
    for c in 0..k {
        let at = 4 + c * CONNECTION;
        let chain = usize::from(r[at + 6]).min(CHAIN);
        let curves = (0..chain).map(|i| u16_at(r, at + 7 + 2 * i)).collect::<Option<Vec<u16>>>()?;
        connections.push(Connection { to: u16_at(r, at)?, length: f32_at(r, at + 2)?, curves });
    }
    Some(NavNode { kind: r[0], index: u16_at(r, 1)?, connections })
}

/// Every nav-node record of a descriptor; `None` when the table does not fit the file.
pub fn parse(b: &[u8]) -> Option<Vec<NavNode>> {
    let (n, _) = header(b)?;
    (0..n).map(|i| parse_record(record(b, i)?)).collect()
}

/// The stored length of the connection a → b: the minimum over every listed a → b connection
/// (gps-complete 2.5, 11.2: the table length, not the nav-curve length; "If a pair is listed twice, the minimum").
pub fn length(nodes: &[NavNode], a: usize, b: usize) -> Option<f32> {
    nodes.get(a)?.connections.iter().filter(|c| usize::from(c.to) == b).map(|c| c.length).reduce(f32::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A descriptor with only the header words the table needs and `records` after it.
    fn synthetic(records: &[NavNode]) -> Vec<u8> {
        let mut b = vec![0u8; 0x60];
        b[0x2c..0x30].copy_from_slice(&(records.len() as u32).to_le_bytes());
        b[0x5c..0x60].copy_from_slice(&0x60u32.to_le_bytes());
        for n in records {
            let mut r = vec![0u8; RECORD];
            r[0] = n.kind;
            r[1..3].copy_from_slice(&n.index.to_le_bytes());
            r[3] = n.connections.len() as u8;
            for (c, conn) in n.connections.iter().enumerate() {
                let at = 4 + c * CONNECTION;
                r[at..at + 2].copy_from_slice(&conn.to.to_le_bytes());
                r[at + 2..at + 6].copy_from_slice(&conn.length.to_le_bytes());
                r[at + 6] = conn.curves.len() as u8;
                for (i, cv) in conn.curves.iter().enumerate() {
                    r[at + 7 + 2 * i..at + 9 + 2 * i].copy_from_slice(&cv.to_le_bytes());
                }
            }
            b.extend(r);
        }
        b
    }

    #[test]
    fn s2_5_nav_table_header_count_0x2c_offset_0x5c_records_0xbc() {
        let nodes = vec![
            NavNode { kind: 0, index: 0, connections: vec![Connection { to: 2, length: 5.0, curves: vec![3, 4] }] },
            NavNode { kind: 0, index: 1, connections: vec![] },
            NavNode { kind: 1, index: 7, connections: vec![Connection { to: 1, length: 24.5, curves: vec![9] }, Connection { to: 0, length: 3.25, curves: vec![] }] },
        ];
        let b = synthetic(&nodes);
        assert_eq!(header(&b), Some((3, 0x60)));
        // spec: length f32 at record +6 for the first connection.
        let r = record(&b, 0).unwrap();
        assert_eq!(f32::from_le_bytes(r[6..10].try_into().unwrap()), 5.0);
        assert_eq!(r[3], 1);
        assert_eq!(parse(&b).unwrap(), nodes);
    }

    #[test]
    fn s2_5_nav_table_pair_listed_twice_takes_minimum() {
        // gps-complete 13.7 (nav-node lookup takes the minimum when a connection is listed twice)
        let nodes = vec![NavNode {
            kind: 0,
            index: 0,
            connections: vec![Connection { to: 1, length: 9.0, curves: vec![0] }, Connection { to: 1, length: 7.5, curves: vec![1] }, Connection { to: 2, length: 1.0, curves: vec![2] }],
        }];
        assert_eq!(length(&nodes, 0, 1), Some(7.5));
        assert_eq!(length(&nodes, 0, 2), Some(1.0));
        assert_eq!(length(&nodes, 0, 3), None);
    }

    #[test]
    fn s2_5_nav_table_short_file_is_none() {
        let mut b = synthetic(&[NavNode { kind: 0, index: 0, connections: vec![] }]);
        b.truncate(b.len() - 1);
        assert!(parse(&b).is_none());
    }
}
