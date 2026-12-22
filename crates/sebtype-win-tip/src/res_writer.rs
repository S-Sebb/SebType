// Pure-Rust Win32 binary resource (.res) writer for embedding multi-size PNG tray icons
// (RT_ICON + RT_GROUP_ICON) and RCDATA (IDR_PIG PNG) directly into sebtype.dll and
// sebtype-en.dll without invoking rc.exe or Python. Apache-2.0, SebType.

pub const RT_ICON: u16 = 3;
pub const RT_RCDATA: u16 = 10;
pub const RT_GROUP_ICON: u16 = 14;

const MEM_MOVEABLE: u16 = 0x0010;
const MEM_PURE: u16 = 0x0020;
const MEM_DISCARDABLE: u16 = 0x1000;
const LANG_EN_US: u16 = 0x0409;

/// Builder for a standard 32-bit Windows `.res` file accepted directly by MSVC `link.exe`.
#[derive(Clone, Debug)]
pub struct ResWriter {
    buf: Vec<u8>,
    next_icon_id: u16,
}

impl Default for ResWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ResWriter {
    pub fn new() -> Self {
        let mut w = Self {
            buf: Vec::with_capacity(64 * 1024),
            next_icon_id: 1,
        };
        // Mandatory 32-byte empty header record identifying a 32-bit .res file.
        w.write_record(0, 0, 0, 0, &[]);
        w
    }

    /// Appends a multi-size PNG icon group (`RT_ICON` entries + `RT_GROUP_ICON` directory).
    /// Each entry is `(pixel_size, png_bytes)` (Windows Vista+ supports PNG-compressed icons).
    pub fn add_icon_group(&mut self, group_id: u16, pngs: &[(u32, &[u8])]) {
        let mut dir = Vec::with_capacity(6 + 14 * pngs.len());
        dir.extend_from_slice(&0u16.to_le_bytes()); // idReserved
        dir.extend_from_slice(&1u16.to_le_bytes()); // idType = ICON
        dir.extend_from_slice(&(pngs.len() as u16).to_le_bytes()); // idCount

        for &(size, png) in pngs {
            let icon_id = self.next_icon_id;
            self.next_icon_id = self.next_icon_id.checked_add(1).expect("too many RT_ICON entries");
            self.write_record(
                RT_ICON,
                icon_id,
                MEM_MOVEABLE | MEM_DISCARDABLE,
                LANG_EN_US,
                png,
            );
            // GRPICONDIRENTRY (14 bytes)
            let dim = (size % 256) as u8;
            dir.push(dim); // bWidth
            dir.push(dim); // bHeight
            dir.push(0); // bColorCount
            dir.push(0); // bReserved
            dir.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
            dir.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
            dir.extend_from_slice(&(png.len() as u32).to_le_bytes()); // dwBytesInRes
            dir.extend_from_slice(&icon_id.to_le_bytes()); // nID
        }

        self.write_record(
            RT_GROUP_ICON,
            group_id,
            MEM_MOVEABLE | MEM_PURE | MEM_DISCARDABLE,
            LANG_EN_US,
            &dir,
        );
    }

    /// Appends an `RT_RCDATA` entry (e.g. `IDR_PIG = 201` PNG).
    pub fn add_rcdata(&mut self, id: u16, data: &[u8]) {
        self.write_record(
            RT_RCDATA,
            id,
            MEM_MOVEABLE | MEM_PURE,
            LANG_EN_US,
            data,
        );
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    fn write_record(&mut self, res_type: u16, res_id: u16, mem_flags: u16, lang_id: u16, data: &[u8]) {
        // 32-byte RESOURCEHEADER (both TYPE and NAME are numeric ordinals: 0xFFFF, id)
        self.buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
        self.buf.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
        self.buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
        self.buf.extend_from_slice(&res_type.to_le_bytes());
        self.buf.extend_from_slice(&0xFFFFu16.to_le_bytes());
        self.buf.extend_from_slice(&res_id.to_le_bytes());
        self.buf.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
        self.buf.extend_from_slice(&mem_flags.to_le_bytes()); // MemoryFlags
        self.buf.extend_from_slice(&lang_id.to_le_bytes()); // LanguageId
        self.buf.extend_from_slice(&0u32.to_le_bytes()); // Version
        self.buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
        self.buf.extend_from_slice(data);
        let pad = (4 - (data.len() % 4)) % 4;
        for _ in 0..pad {
            self.buf.push(0);
        }
    }
}
