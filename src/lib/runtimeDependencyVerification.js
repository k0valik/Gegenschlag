// Pure helpers for optional upstream artifact verification metadata (checksum lists and detached
// signatures). No network/fs access happens here. The downloader uses these helpers to validate
// metadata, parse upstream checksum files fail-closed, and report signature metadata honestly as
// inspection-only (the built-in downloader never claims to have cryptographically verified a
// detached signature it cannot verify).
const CHECKSUM_TYPES = Object.freeze(['sha256-list']);
const SIGNATURE_TYPES = Object.freeze(['pgp-detached', 'minisign']);
const SHA256_RE = /^[0-9a-f]{64}$/;
const HEX_FINGERPRINT_RE = /^(?:[0-9a-fA-F]{16}|[0-9a-fA-F]{40}|[0-9a-fA-F]{64})$/;

function isObject(value) {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function hasPlaceholder(value) {
  if (typeof value !== 'string') return false;
  const trimmed = value.trim();
  return !trimmed || /[<>]/.test(trimmed) || /placeholder|example\.com|change_me|changeme|todo/i.test(trimmed) || /^todo$/i.test(trimmed);
}

function isHttpsUrl(value) {
  if (typeof value !== 'string' || hasPlaceholder(value)) return false;
  if (!value.startsWith('https://')) return false;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' && url.hostname.length > 0 && !url.username && !url.password;
  } catch {
    return false;
  }
}

// Checksum-list entry names are data (not filesystem paths), but we still restrict them to safe
// relative POSIX-style names so metadata cannot smuggle traversal/placeholder values.
function isSafeEntryName(value) {
  if (typeof value !== 'string' || value.length === 0 || value !== value.trim()) return false;
  if (value.startsWith('/') || value.startsWith('\\') || /^[A-Za-z]:/.test(value) || value.includes('\0')) return false;
  if (value.includes('\\') || hasPlaceholder(value)) return false;
  return value.split('/').every(part => part.length > 0 && part !== '.' && part !== '..');
}

function isFingerprint(value) {
  return typeof value === 'string' && HEX_FINGERPRINT_RE.test(value);
}

function validateUrl(value, label, allowedPrefix, errors) {
  if (!isHttpsUrl(value)) {
    errors.push(`${label} must be an exact https URL (no placeholders)`);
    return;
  }
  if (value.includes('releases/latest')) errors.push(`${label} must not use releases/latest`);
  if (typeof allowedPrefix === 'string' && allowedPrefix && !value.startsWith(allowedPrefix)) {
    errors.push(`${label} must start with the official pinned origin prefix ${allowedPrefix}`);
  }
}

function validateChecksumsMetadata(meta, { label = 'checksums', allowedPrefix = '' } = {}) {
  const errors = [];
  if (!isObject(meta)) return [`${label} must be an object`];
  if (!CHECKSUM_TYPES.includes(meta.type)) {
    errors.push(`${label}.type must be one of ${CHECKSUM_TYPES.join(', ')}`);
  }
  validateUrl(meta.url, `${label}.url`, allowedPrefix, errors);
  if (meta.file !== undefined && !isSafeEntryName(meta.file)) {
    errors.push(`${label}.file must be a safe relative checksum entry name`);
  }
  return errors;
}

function validateSignatureMetadata(meta, { label = 'signature', allowedPrefix = '' } = {}) {
  const errors = [];
  if (!isObject(meta)) return [`${label} must be an object`];
  if (!SIGNATURE_TYPES.includes(meta.type)) {
    errors.push(`${label}.type must be one of ${SIGNATURE_TYPES.join(', ')}`);
  }
  validateUrl(meta.url, `${label}.url`, allowedPrefix, errors);
  if (meta.keyFingerprint !== undefined && !isFingerprint(meta.keyFingerprint)) {
    errors.push(`${label}.keyFingerprint must be a 16, 40 or 64 character hex fingerprint when present`);
  }
  if (meta.keyUrl !== undefined) {
    validateUrl(meta.keyUrl, `${label}.keyUrl`, '', errors);
  }
  return errors;
}

// Parses common SHA-256 checksum list formats:
//   "<64-hex>  <file>" (FFmpeg-Builds checksums.sha256, Node.js SHASUMS256.txt)
//   "<64-hex> *<file>" (coreutils binary mode)
//   "SHA256 (<file>) = <64-hex>" (BSD style)
// Fails closed on malformed non-comment lines, conflicting duplicate entries or empty lists.
function parseSha256List(text) {
  if (typeof text !== 'string') throw new Error('Checksum list must be text.');
  const entries = new Map();
  const lines = text.split(/\r?\n/);
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index].trim();
    if (!line || line.startsWith('#')) continue;
    let hash = '';
    let name = '';
    const bsd = /^SHA256\s*\((.+)\)\s*=\s*([0-9a-fA-F]{64})$/.exec(line);
    if (bsd) {
      name = bsd[1].trim();
      hash = bsd[2].toLowerCase();
    } else {
      const gnu = /^([0-9a-fA-F]{64})[ \t]+(\*?)(.+)$/.exec(line);
      if (!gnu) throw new Error(`Malformed checksum entry on line ${index + 1}.`);
      hash = gnu[1].toLowerCase();
      name = gnu[3].trim();
    }
    if (!isSafeEntryName(name)) throw new Error(`Unsafe checksum entry name on line ${index + 1}.`);
    if (entries.has(name) && entries.get(name) !== hash) {
      throw new Error(`Conflicting checksum entries for ${name}.`);
    }
    if (!entries.has(name)) entries.set(name, hash);
  }
  if (!entries.size) throw new Error('Checksum list contains no entries.');
  return entries;
}

function checksumForEntry(entries, file) {
  if (!(entries instanceof Map) || typeof file !== 'string') return null;
  return entries.get(file) || null;
}

function defaultChecksumFileName(download) {
  if (!isObject(download)) return '';
  if (download.archive === 'file' && typeof download.fileName === 'string' && download.fileName) return download.fileName;
  if (typeof download.url !== 'string') return '';
  try {
    const part = new URL(download.url).pathname.split('/').pop() || '';
    return decodeURIComponent(part);
  } catch {
    return '';
  }
}

// Produces an honest inspection report for detached-signature metadata. Cryptographic verification
// is intentionally not claimed: no built-in cross-platform OpenPGP/minisign verifier or trusted
// key ring is available in this dependency-free module.
function inspectSignatureMetadata(signature) {
  if (!isObject(signature)) return null;
  return {
    type: signature.type,
    url: signature.url || '',
    ...(signature.keyFingerprint ? { keyFingerprint: signature.keyFingerprint } : {}),
    ...(signature.keyUrl ? { keyUrl: signature.keyUrl } : {}),
    verified: false,
    status: 'metadata-only',
    reason: 'Detached signature metadata is recorded for inspection but not cryptographically verified by the built-in downloader.'
  };
}

module.exports = {
  CHECKSUM_TYPES,
  SIGNATURE_TYPES,
  SHA256_RE,
  isSafeEntryName,
  isFingerprint,
  validateChecksumsMetadata,
  validateSignatureMetadata,
  parseSha256List,
  checksumForEntry,
  defaultChecksumFileName,
  inspectSignatureMetadata
};
