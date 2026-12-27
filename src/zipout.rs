//! A zip file written as it is sent (group 3 T5, file 12 BL.2 h–j): stored entries (no
//! compression), Zip64 always, names in UTF-8 (flag bit 11), each file's CRC-32 computed while
//! it is read and written after its data in a data descriptor (flag bit 3), so nothing is held
//! back and no temporary file is made. Python's `zipfile` and `unzip -t` read it.

/// CRC-32 (IEEE 802.3, the zip one), by a table made once.
pub struct Crc32 {
    value: u32,
}

const fn table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static TABLE: [u32; 256] = table();

impl Default for Crc32 {
    fn default() -> Self {
        Crc32 { value: !0 }
    }
}

impl Crc32 {
    pub fn update(&mut self, bytes: &[u8]) {
        let mut c = self.value;
        for b in bytes {
            c = TABLE[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
        }
        self.value = c;
    }

    pub fn value(&self) -> u32 {
        !self.value
    }
}

/// One entry as the central directory lists it.
struct Central {
    name: Vec<u8>,
    crc: u32,
    size: u64,
    offset: u64,
    folder: bool,
    dos_time: u16,
    dos_date: u16,
    stamp: Option<[u8; 9]>,
    /// Written with Zip64 fields in its local header and data descriptor.
    zip64: bool,
}

/// Writes a zip into `out` as it goes: `bytes()` gives what is ready to send.
///
/// The plain form wherever it holds, for the readers built into systems (round 1, MUST 6:
/// Windows Explorer): an entry gets Zip64 fields only when it needs them (its size when opened
/// is 4 GiB or more, or it starts past 4 GiB), and the end gets the Zip64 records only when
/// there are 65,535 entries or more or the central directory lies or ends past 4 GiB. Every
/// entry's CRC and sizes follow its data in a data descriptor (flag bit 3): 32-bit for a plain
/// entry, 64-bit for a Zip64 one.
#[derive(Default)]
pub struct Zip {
    ready: Vec<u8>,
    at: u64,
    central: Vec<Central>,
    open: Option<(usize, Crc32, u64)>,
}

const VERSION_PLAIN: u16 = 20;
const VERSION_ZIP64: u16 = 45;
const FLAGS: u16 = 0x0808; // data descriptor, UTF-8 names
const MAX32: u64 = 0xFFFF_FFFF;
/// The longest name an entry can have.
pub const MOST_NAME: usize = 0xFFFF;

/// The time field readers take as local time: this server's clock, which stands where the people
/// are (docs/install.md). `stamp` gives the exact time beside it to the readers that know it.
fn local(mtime_ns: i64) -> i64 {
    use chrono::{Local, TimeZone};
    let secs = mtime_ns.div_euclid(1_000_000_000);
    let ahead = Local.timestamp_opt(secs, 0).earliest();
    secs.saturating_add(ahead.map_or(0, |t| i64::from(t.offset().local_minus_utc())))
}

/// The "extended timestamp" field (0x5455): the modified time in UTC seconds. None for a time
/// its 32 bits cannot hold.
fn stamp(mtime_ns: i64) -> Option<[u8; 9]> {
    let secs = i32::try_from(mtime_ns.div_euclid(1_000_000_000)).ok()?;
    let mut f = [0x55, 0x54, 5, 0, 1, 0, 0, 0, 0];
    f[5..].copy_from_slice(&secs.to_le_bytes());
    Some(f)
}

/// The date and time fields for `secs`, seconds since 1970 on the clock they are read by.
fn dos(secs: i64) -> (u16, u16) {
    let secs = secs.max(315_532_800); // not before 1980
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let year = (y - 1980).clamp(0, 127) as u16;
    let date = (year << 9) | ((m as u16) << 5) | d as u16;
    let time = (((rest / 3600) as u16) << 11)
        | ((((rest % 3600) / 60) as u16) << 5)
        | (((rest % 60) / 2) as u16);
    (time, date)
}

impl Zip {
    fn put(&mut self, bytes: &[u8]) {
        self.ready.extend_from_slice(bytes);
        self.at += bytes.len() as u64;
    }

    fn u16(&mut self, v: u16) {
        self.put(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.put(&v.to_le_bytes());
    }

    /// What is ready to send, taken out.
    pub fn bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.ready)
    }

    /// Bytes written so far.
    pub fn written(&self) -> u64 {
        self.at
    }

    /// `size` is the most the entry will hold (a file's size when it was opened; it is never
    /// read past that).
    fn header(&mut self, name: &[u8], mtime_ns: i64, folder: bool, size: u64) {
        assert!(self.open.is_none(), "an entry is still open");
        assert!(name.len() <= MOST_NAME, "a name too long for a zip entry");
        let (dos_time, dos_date) = dos(local(mtime_ns));
        let stamp = stamp(mtime_ns);
        let more = stamp.map_or(0, |s| s.len() as u16);
        let offset = self.at;
        let zip64 = size >= MAX32 || offset >= MAX32;
        self.u32(0x0403_4b50);
        self.u16(if zip64 { VERSION_ZIP64 } else { VERSION_PLAIN });
        self.u16(FLAGS);
        self.u16(0); // stored
        self.u16(dos_time);
        self.u16(dos_date);
        self.u32(0); // CRC in the descriptor
        if zip64 {
            self.u32(0xFFFF_FFFF);
            self.u32(0xFFFF_FFFF);
        } else {
            self.u32(0);
            self.u32(0);
        }
        self.u16(name.len() as u16);
        self.u16(more + if zip64 { 20 } else { 0 });
        self.put(name);
        if zip64 {
            // Zip64 extra field: the sizes are in the descriptor.
            self.u16(0x0001);
            self.u16(16);
            self.u64(0);
            self.u64(0);
        }
        self.put(stamp.as_ref().map_or(&[][..], |s| &s[..]));
        self.central.push(Central {
            name: name.to_vec(),
            crc: 0,
            size: 0,
            offset,
            folder,
            dos_time,
            dos_date,
            stamp,
            zip64,
        });
        self.open = Some((self.central.len() - 1, Crc32::default(), 0));
    }

    /// Begins a file entry of at most `size` bytes (its size when opened); its bytes follow
    /// with `data`, then `end_file`.
    pub fn begin_file(&mut self, name: &[u8], mtime_ns: i64, size: u64) {
        self.header(name, mtime_ns, false, size);
    }

    pub fn data(&mut self, bytes: &[u8]) {
        let (_, crc, size) = self.open.as_mut().expect("an entry is open");
        crc.update(bytes);
        *size += bytes.len() as u64;
        self.put(bytes);
    }

    /// Ends the open entry with its data descriptor.
    pub fn end_file(&mut self) {
        let (i, crc, size) = self.open.take().expect("an entry is open");
        let crc = crc.value();
        self.central[i].crc = crc;
        self.central[i].size = size;
        let zip64 = self.central[i].zip64;
        assert!(zip64 || size < MAX32, "a plain entry grew past 4 GiB");
        self.u32(0x0807_4b50);
        self.u32(crc);
        if zip64 {
            self.u64(size);
            self.u64(size);
        } else {
            self.u32(size as u32);
            self.u32(size as u32);
        }
    }

    /// A folder entry (its name ends with '/'), empty.
    pub fn folder(&mut self, name: &[u8], mtime_ns: i64) {
        let mut n = name.to_vec();
        if !n.ends_with(b"/") {
            n.push(b'/');
        }
        self.header(&n, mtime_ns, true, 0);
        self.end_file();
    }

    /// The central directory and the end records (the Zip64 ones only when needed).
    pub fn finish(&mut self) {
        assert!(self.open.is_none(), "an entry is still open");
        let start = self.at;
        let central = std::mem::take(&mut self.central);
        for c in &central {
            let big_size = c.size >= MAX32;
            let big_offset = c.offset >= MAX32;
            let mut extra: Vec<u8> = Vec::new();
            if big_size {
                extra.extend_from_slice(&c.size.to_le_bytes());
                extra.extend_from_slice(&c.size.to_le_bytes());
            }
            if big_offset {
                extra.extend_from_slice(&c.offset.to_le_bytes());
            }
            let version = if c.zip64 || !extra.is_empty() {
                VERSION_ZIP64
            } else {
                VERSION_PLAIN
            };
            self.u32(0x0201_4b50);
            self.u16(version | (3 << 8)); // made on Unix
            self.u16(version);
            self.u16(FLAGS);
            self.u16(0);
            self.u16(c.dos_time);
            self.u16(c.dos_date);
            self.u32(c.crc);
            let size32 = if big_size { 0xFFFF_FFFF } else { c.size as u32 };
            self.u32(size32);
            self.u32(size32);
            self.u16(c.name.len() as u16);
            let more = c.stamp.map_or(0, |s| s.len() as u16);
            self.u16(
                more + if extra.is_empty() {
                    0
                } else {
                    extra.len() as u16 + 4
                },
            );
            self.u16(0); // comment
            self.u16(0); // disk
            self.u16(0); // internal attributes
            let mode: u32 = if c.folder { 0o040755 } else { 0o100644 };
            self.u32(mode << 16 | if c.folder { 0x10 } else { 0 });
            self.u32(if big_offset {
                0xFFFF_FFFF
            } else {
                c.offset as u32
            });
            self.put(&c.name);
            if !extra.is_empty() {
                self.u16(0x0001);
                self.u16(extra.len() as u16);
                self.put(&extra);
            }
            self.put(c.stamp.as_ref().map_or(&[][..], |s| &s[..]));
        }
        let size = self.at - start;
        let n = central.len() as u64;
        // 0xFFFF in the plain record means "look in the Zip64 one", so exactly 65,535 needs it too.
        let zip64_end = n >= 0xFFFF || start >= MAX32 || size >= MAX32;
        if zip64_end {
            let end64 = self.at;
            self.u32(0x0606_4b50);
            self.u64(44);
            self.u16(VERSION_ZIP64 | (3 << 8));
            self.u16(VERSION_ZIP64);
            self.u32(0);
            self.u32(0);
            self.u64(n);
            self.u64(n);
            self.u64(size);
            self.u64(start);
            self.u32(0x0706_4b50);
            self.u32(0);
            self.u64(end64);
            self.u32(1);
        }
        self.u32(0x0605_4b50);
        self.u16(0);
        self.u16(0);
        let n16 = n.min(0xFFFF) as u16;
        self.u16(n16);
        self.u16(n16);
        self.u32(if size >= MAX32 {
            0xFFFF_FFFF
        } else {
            size as u32
        });
        self.u32(if start >= MAX32 {
            0xFFFF_FFFF
        } else {
            start as u32
        });
        self.u16(0);
    }
}

/// A name for the zip: lossy UTF-8, each part plain, never a leading slash, and one Windows
/// opens as a plain name inside the zip's folder (group 3 panel, security SHOULD 2): no drive
/// letter (`C:`), no characters Windows refuses in a name, no trailing dot or space (Windows
/// trims them, so ".. " would be ".."), no device name (CON, NUL, COM1 …). The names on the
/// disk stay as they are; only the zip's entry changes.
pub fn zip_name(parts: &[Vec<u8>]) -> String {
    parts
        .iter()
        .map(|p| zip_part(&String::from_utf8_lossy(p)))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn zip_part(raw: &str) -> String {
    if raw.is_empty() || raw == "." || raw == ".." {
        return String::new();
    }
    let mut s: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if s.ends_with('.') || s.ends_with(' ') {
        s.push('_');
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if device {
        s.insert(0, '_');
    }
    s
}

/// A name of the zip as Windows compares it: names that differ only in capitals are one there.
pub fn name_key(name: &str) -> String {
    crate::db::name_key(name.as_bytes())
}

/// The name at one folder of the zip not yet given there: "name (2)", "name (3)" … before the
/// extension of a file. `taken` holds the names given so far, each as `name_key` makes it.
pub fn free_in(taken: &mut std::collections::HashSet<String>, name: &str, folder: bool) -> String {
    if taken.insert(name_key(name)) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if !folder && i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut k = 2;
    loop {
        let candidate = format!("{stem} ({k}){ext}");
        if taken.insert(name_key(&candidate)) {
            return candidate;
        }
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_known_value() {
        let mut c = Crc32::default();
        c.update(b"123456789");
        assert_eq!(c.value(), 0xCBF4_3926);
    }

    #[test]
    fn names_are_plain_and_numbered_once_taken() {
        assert_eq!(zip_name(&[b"a".to_vec(), b"b/c".to_vec()]), "a/b_c");
        assert_eq!(
            zip_name(&[b"".to_vec(), b"..".to_vec(), b"x".to_vec()]),
            "x"
        );
        assert_eq!(zip_name(&[vec![0xff, b'a']]), "\u{fffd}a");
        let mut taken = std::collections::HashSet::new();
        assert_eq!(free_in(&mut taken, "a.jpg", false), "a.jpg");
        assert_eq!(free_in(&mut taken, "a.jpg", false), "a (2).jpg");
        assert_eq!(free_in(&mut taken, "a.jpg", false), "a (3).jpg");
        assert_eq!(free_in(&mut taken, "Trip.2019", true), "Trip.2019");
        assert_eq!(free_in(&mut taken, "Trip.2019", true), "Trip.2019 (2)");
    }

    /// Round 1, MUST 6: the plain form unless an entry needs Zip64 fields.
    #[test]
    fn zip64_fields_only_where_needed() {
        let mut z = Zip::default();
        z.folder(b"A", 0);
        z.begin_file(b"A/small.txt", 0, 5);
        z.data(b"small");
        z.end_file();
        z.begin_file(b"A/big.bin", 0, 5 << 30);
        z.data(b"x");
        z.end_file();
        z.finish();
        let b = z.bytes();
        // Local headers: version 20, no extra; the big one: version 45 with its Zip64 extra.
        let locals: Vec<usize> = b
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == [0x50, 0x4b, 0x03, 0x04])
            .map(|(i, _)| i)
            .collect();
        assert_eq!(locals.len(), 3);
        let version = |at: usize| u16::from_le_bytes([b[at + 4], b[at + 5]]);
        let extra = |at: usize| u16::from_le_bytes([b[at + 28], b[at + 29]]);
        assert_eq!((version(locals[0]), extra(locals[0])), (20, 9));
        assert_eq!((version(locals[1]), extra(locals[1])), (20, 9));
        assert_eq!((version(locals[2]), extra(locals[2])), (45, 29));
        // No Zip64 end records for three entries near the start.
        assert!(!b.windows(4).any(|w| w == [0x50, 0x4b, 0x06, 0x06]));
        let end = b.len() - 22;
        assert_eq!(&b[end..end + 4], &[0x50, 0x4b, 0x05, 0x06]);
        assert_eq!(u16::from_le_bytes([b[end + 10], b[end + 11]]), 3);
    }

    /// Of `n` entries: whether the end has the Zip64 records, and the plain record's count.
    fn end_of(n: usize) -> (bool, u16) {
        let mut z = Zip::default();
        for i in 0..n {
            z.folder(format!("{i}").as_bytes(), 0);
            z.bytes();
        }
        z.finish();
        let b = z.bytes();
        let end = b.len() - 22;
        assert_eq!(&b[end..end + 4], &[0x50, 0x4b, 0x05, 0x06]);
        // The Zip64 locator stands right before the plain record.
        let zip64 = b[end - 20..end - 16] == [0x50, 0x4b, 0x06, 0x07];
        (zip64, u16::from_le_bytes([b[end + 10], b[end + 11]]))
    }

    /// 0xFFFF in the plain end record means "look in the Zip64 one": from exactly 65,535 entries
    /// on it is there (panel of group 3, code NIT 5).
    #[test]
    fn the_end_is_zip64_from_exactly_65535_entries() {
        assert_eq!(end_of(65_534), (false, 65_534));
        assert_eq!(end_of(65_535), (true, 0xFFFF));
        assert_eq!(end_of(65_536), (true, 0xFFFF));
    }

    /// Windows puts names that differ only in capitals on one name: the second is numbered
    /// (panel of group 3, security R2-1).
    #[test]
    fn names_that_differ_only_in_capitals_are_numbered() {
        let mut taken = std::collections::HashSet::new();
        assert_eq!(free_in(&mut taken, "A (2).jpg", false), "A (2).jpg");
        assert_eq!(free_in(&mut taken, "A.jpg", false), "A.jpg");
        assert_eq!(free_in(&mut taken, "a.jpg", false), "a (3).jpg");
        assert_eq!(free_in(&mut taken, "Álbum", true), "Álbum");
        assert_eq!(free_in(&mut taken, "álbum", true), "álbum (2)");
        assert_eq!(free_in(&mut taken, "ALBUM", true), "ALBUM");
    }

    #[test]
    fn dos_time_of_a_known_day() {
        // 2024-02-29 13:45:30 on the clock it is read by.
        let (t, d) = dos(1_709_214_330);
        assert_eq!(d, ((2024 - 1980) << 9) | (2 << 5) | 29);
        assert_eq!(t, (13 << 11) | (45 << 5) | 15);
    }
}
