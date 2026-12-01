// Lossless metadata scrubbers for the EXIF scrubber page.
// Both work on the file's bytes directly, so pixels, audio and video are
// never re-encoded. Each returns { blob, removed } where `removed` lists
// what was stripped.

function fourcc(u8, off) {
  return String.fromCharCode(u8[off], u8[off + 1], u8[off + 2], u8[off + 3]);
}

// ---------- WebP ----------
// A WebP file is a RIFF container: "RIFF" <size> "WEBP" followed by chunks.
// Metadata lives in the EXIF and "XMP " chunks; the VP8X chunk carries flags
// announcing them. We drop those chunks, clear the flags and rewrite the
// RIFF size. Animation, alpha and the ICC colour profile are kept.
async function scrubWebp(file) {
  const u8 = new Uint8Array(await file.arrayBuffer());
  if (u8.length < 12 || fourcc(u8, 0) !== 'RIFF' || fourcc(u8, 8) !== 'WEBP') {
    throw new Error('Not a valid WebP file.');
  }
  const dv = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);
  const parts = [];
  const removed = new Set();
  let bodyLen = 4; // "WEBP"
  let off = 12;
  while (off + 8 <= u8.length) {
    const type = fourcc(u8, off);
    const size = dv.getUint32(off + 4, true);
    const total = 8 + size + (size & 1); // chunks are padded to even length
    if (off + 8 + size > u8.length) throw new Error('Truncated WebP chunk.');
    if (type === 'EXIF' || type === 'XMP ') {
      removed.add(type.trim());
    } else {
      const chunk = u8.slice(off, Math.min(off + total, u8.length));
      if (type === 'VP8X' && chunk.length > 8) chunk[8] &= ~0x0c; // clear EXIF (0x08) and XMP (0x04) flags
      parts.push(chunk);
      bodyLen += chunk.length;
    }
    off += total;
  }
  const header = new Uint8Array(12);
  header.set([0x52, 0x49, 0x46, 0x46], 0); // RIFF
  new DataView(header.buffer).setUint32(4, bodyLen, true);
  header.set([0x57, 0x45, 0x42, 0x50], 8); // WEBP
  return { blob: new Blob([header, ...parts], { type: 'image/webp' }), removed: [...removed] };
}

// ---------- MP4 / MOV ----------
// MP4 and QuickTime files are trees of boxes. Location, device and tag
// metadata live in `udta` and `meta` boxes (and XMP in a `uuid` box);
// recording times live in the mvhd/tkhd/mdhd headers.
//
// Metadata boxes are overwritten in place with a zero-filled `free` box of
// the same size instead of being cut out. Cutting would shift the media data
// and break the chunk offset tables (stco/co64) that point into it.
//
// Only the small header boxes are read into memory; the media data (mdat),
// which can be gigabytes, is passed through as a slice of the original file.
const XMP_UUID = 'be7acfcb97a942e89c71999491e3afac';
const MP4_CONTAINERS = new Set(['moov', 'trak', 'mdia', 'minf', 'edts', 'mvex', 'moof', 'traf']);
const MP4_STRIP = new Set(['udta', 'meta']);
const MP4_TIMED = new Set(['mvhd', 'tkhd', 'mdhd']);

function hex(u8, off, len) {
  let s = '';
  for (let i = 0; i < len; i++) s += u8[off + i].toString(16).padStart(2, '0');
  return s;
}

// Read a box header at `off`. Returns null if it doesn't fit in [off, end).
function mp4Box(u8, dv, off, end) {
  if (off + 8 > end) return null;
  let size = dv.getUint32(off);
  const type = fourcc(u8, off + 4);
  let hdr = 8;
  if (size === 1) {
    if (off + 16 > end) return null;
    size = Number(dv.getBigUint64(off + 8));
    hdr = 16;
  } else if (size === 0) {
    size = end - off; // box runs to the end of its parent
  }
  if (size < hdr || off + size > end) return null;
  const isXmp = type === 'uuid' && off + hdr + 16 <= end && hex(u8, off + hdr, 16) === XMP_UUID;
  return { size, type, hdr, isXmp };
}

// Scrub every box in u8[start, end) in place.
function mp4ScrubTree(u8, dv, start, end, removed) {
  let off = start;
  while (off < end) {
    const b = mp4Box(u8, dv, off, end);
    if (!b) break;
    if (MP4_STRIP.has(b.type) || b.isXmp) {
      removed.add(b.isXmp ? 'XMP' : b.type);
      u8.set([0x66, 0x72, 0x65, 0x65], off + 4); // "free"
      u8.fill(0, off + b.hdr, off + b.size);
    } else if (MP4_CONTAINERS.has(b.type)) {
      mp4ScrubTree(u8, dv, off + b.hdr, off + b.size, removed);
    } else if (MP4_TIMED.has(b.type)) {
      // Full box: version(1) flags(3), then creation + modification time,
      // 4 bytes each in version 0, 8 bytes each in version 1.
      const p = off + b.hdr;
      const len = u8[p] === 1 ? 16 : 8;
      if (p + 4 + len <= off + b.size) {
        u8.fill(0, p + 4, p + 4 + len);
        removed.add('timestamps');
      }
    }
    off += b.size;
  }
}

async function scrubMp4(file) {
  const parts = [];
  const removed = new Set();
  let sawMoov = false;
  let off = 0;
  while (off < file.size) {
    const head = new Uint8Array(await file.slice(off, Math.min(off + 40, file.size)).arrayBuffer());
    const b = mp4Box(head, new DataView(head.buffer), 0, head.length);
    // mp4Box bounds-checks against the bytes read; recheck size against the file.
    let size;
    if (b) {
      size = b.size;
    } else {
      const dv = new DataView(head.buffer);
      if (head.length < 8) throw new Error('Truncated MP4 box.');
      const s32 = dv.getUint32(0);
      size = s32 === 1 ? Number(dv.getBigUint64(8)) : s32 === 0 ? file.size - off : s32;
    }
    if (size < 8 || off + size > file.size) throw new Error('Not a valid MP4/MOV file.');
    const type = fourcc(head, 4);
    if (type === 'moov' || MP4_STRIP.has(type) || type === 'uuid') {
      if (type === 'moov') sawMoov = true;
      const u8 = new Uint8Array(await file.slice(off, off + size).arrayBuffer());
      mp4ScrubTree(u8, new DataView(u8.buffer), 0, u8.length, removed);
      parts.push(u8);
    } else {
      parts.push(file.slice(off, off + size)); // e.g. mdat: passed through untouched
    }
    off += size;
  }
  if (!sawMoov) throw new Error('No movie header found; not a valid MP4/MOV file.');
  return { blob: new Blob(parts, { type: file.type || 'video/mp4' }), removed: [...removed] };
}
