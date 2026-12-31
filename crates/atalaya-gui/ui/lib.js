(function (root) {
  'use strict';

  const MAX_CHUNK_BYTES = 65536;
  const B64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const B64_LOOKUP = new Int16Array(256).fill(-1);
  for (let i = 0; i < B64_ALPHABET.length; i += 1) {
    B64_LOOKUP[B64_ALPHABET.charCodeAt(i)] = i;
  }

  const STATE_META = {
    working: { label: 'Working', tone: 'working' },
    waiting: { label: 'Waiting', tone: 'waiting' },
    blocked: { label: 'Blocked', tone: 'blocked' },
    attention: { label: 'Attention', tone: 'attention' },
    exited: { label: 'Exited', tone: 'exited' }
  };

  /**
   * Encode a Uint8Array into a standard base64 string.
   * @param {Uint8Array} bytes
   * @returns {string}
   */
  function bytesToBase64(bytes) {
    if (!(bytes instanceof Uint8Array)) {
      throw new TypeError('Expected Uint8Array');
    }
    if (bytes.length === 0) {
      return '';
    }
    const parts = [];
    for (let i = 0; i < bytes.length; i += 3) {
      const b0 = bytes[i];
      const hasB1 = i + 1 < bytes.length;
      const hasB2 = i + 2 < bytes.length;
      const b1 = hasB1 ? bytes[i + 1] : 0;
      const b2 = hasB2 ? bytes[i + 2] : 0;
      const triple = (b0 << 16) | (b1 << 8) | b2;
      parts.push(
        B64_ALPHABET[(triple >> 18) & 63],
        B64_ALPHABET[(triple >> 12) & 63],
        hasB1 ? B64_ALPHABET[(triple >> 6) & 63] : '=',
        hasB2 ? B64_ALPHABET[triple & 63] : '='
      );
    }
    return parts.join('');
  }

  /**
   * Decode a base64 string into a Uint8Array.
   * @param {string} base64
   * @returns {Uint8Array}
   */
  function base64ToBytes(base64) {
    if (typeof base64 !== 'string') {
      throw new TypeError('Expected base64 string');
    }
    const cleaned = base64.replace(/\s+/g, '');
    if (cleaned.length === 0) {
      return new Uint8Array(0);
    }
    if (cleaned.length % 4 !== 0) {
      throw new Error('Invalid base64 length');
    }
    let padding = 0;
    if (cleaned.endsWith('==')) {
      padding = 2;
    } else if (cleaned.endsWith('=')) {
      padding = 1;
    }
    const outLen = (cleaned.length / 4) * 3 - padding;
    const out = new Uint8Array(outLen);
    let outIdx = 0;

    for (let i = 0; i < cleaned.length; i += 4) {
      const c0 = B64_LOOKUP[cleaned.charCodeAt(i)];
      const c1 = B64_LOOKUP[cleaned.charCodeAt(i + 1)];
      const ch2 = cleaned.charAt(i + 2);
      const ch3 = cleaned.charAt(i + 3);
      const isPad2 = ch2 === '=';
      const isPad3 = ch3 === '=';
      const c2 = isPad2 ? 0 : B64_LOOKUP[ch2.charCodeAt(0)];
      const c3 = isPad3 ? 0 : B64_LOOKUP[ch3.charCodeAt(0)];

      if (c0 < 0 || c1 < 0 || (!isPad2 && c2 < 0) || (!isPad3 && c3 < 0)) {
        throw new Error('Invalid base64 character');
      }
      if (isPad2 && !isPad3) {
        throw new Error('Invalid base64 padding');
      }
      if ((isPad2 || isPad3) && i + 4 < cleaned.length) {
        throw new Error('Unexpected base64 padding');
      }

      const triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
      if (outIdx < outLen) {
        out[outIdx++] = (triple >> 16) & 0xff;
      }
      if (!isPad2 && outIdx < outLen) {
        out[outIdx++] = (triple >> 8) & 0xff;
      }
      if (!isPad3 && outIdx < outLen) {
        out[outIdx++] = triple & 0xff;
      }
    }
    return out;
  }

  /**
   * Encode a UTF-8 string into Uint8Array.
   * @param {string} text
   * @returns {Uint8Array}
   */
  function utf8ToBytes(text) {
    return new TextEncoder().encode(String(text));
  }

  /**
   * Split a Uint8Array into chunks of at most maxBytes.
   * @param {Uint8Array} bytes
   * @param {number} [maxBytes=65536]
   * @returns {Uint8Array[]}
   */
  function chunkBytes(bytes, maxBytes = MAX_CHUNK_BYTES) {
    if (!(bytes instanceof Uint8Array)) {
      throw new TypeError('Expected Uint8Array');
    }
    if (!Number.isInteger(maxBytes) || maxBytes <= 0) {
      throw new RangeError('maxBytes must be a positive integer');
    }
    if (bytes.length === 0) {
      return [];
    }
    const chunks = [];
    for (let offset = 0; offset < bytes.length; offset += maxBytes) {
      chunks.push(bytes.subarray(offset, Math.min(offset + maxBytes, bytes.length)));
    }
    return chunks;
  }

  /**
   * Group spaces by repository name while preserving first-seen order.
   * @param {Array<{repo?: string}>} spaces
   * @returns {Array<{repo: string, spaces: Array}>}
   */
  function groupSpacesByRepo(spaces) {
    if (!Array.isArray(spaces) || spaces.length === 0) {
      return [];
    }
    const groups = [];
    const byRepo = new Map();
    for (const space of spaces) {
      if (!space || typeof space !== 'object') {
        continue;
      }
      const repo = typeof space.repo === 'string' && space.repo.length > 0 ? space.repo : 'unknown';
      let group = byRepo.get(repo);
      if (!group) {
        group = { repo, spaces: [] };
        byRepo.set(repo, group);
        groups.push(group);
      }
      group.spaces.push(space);
    }
    return groups;
  }

  /**
   * Map a tab state string to display label and CSS tone.
   * @param {string|null|undefined} state
   * @returns {{label: string, tone: string}}
   */
  function stateMeta(state) {
    if (typeof state === 'string' && Object.prototype.hasOwnProperty.call(STATE_META, state)) {
      return STATE_META[state];
    }
    return { label: 'Unknown', tone: 'unknown' };
  }

  /**
   * Map a tab state string to a human-readable label.
   * @param {string|null|undefined} state
   * @returns {string}
   */
  function stateLabel(state) {
    return stateMeta(state).label;
  }

  /**
   * Return the comment target for a diff line, or null if not commentable.
   * @param {string} filePath
   * @param {{kind?: string, new?: number|null}|null|undefined} line
   * @returns {{file: string, line: number}|null}
   */
  function diffLineCommentTarget(filePath, line) {
    if (typeof filePath !== 'string' || filePath.length === 0) {
      return null;
    }
    if (!line || typeof line !== 'object') {
      return null;
    }
    if (line.kind === 'hunk' || line.kind === 'removed') {
      return null;
    }
    if (line.new == null || !Number.isInteger(line.new) || line.new <= 0) {
      return null;
    }
    return { file: filePath, line: line.new };
  }

  function parseStrictInt(value) {
    if (typeof value === 'number') {
      return Number.isInteger(value) ? value : null;
    }
    if (typeof value === 'string') {
      const trimmed = value.trim();
      if (!/^-?\d+$/.test(trimmed)) {
        return null;
      }
      const parsed = Number(trimmed);
      return Number.isSafeInteger(parsed) ? parsed : null;
    }
    return null;
  }

  /**
   * Validate and convert settings form values into a Settings payload.
   * @param {Record<string, unknown>} raw
   * @returns {{ok: true, settings: object} | {ok: false, error: string}}
   */
  function parseSettingsForm(raw) {
    if (!raw || typeof raw !== 'object') {
      return { ok: false, error: 'Settings values are required.' };
    }
    const scrollback = parseStrictInt(raw.scrollback_lines);
    if (scrollback === null || scrollback < 0 || scrollback > 20000) {
      return { ok: false, error: 'Scrollback lines must be an integer between 0 and 20000.' };
    }
    const idleMinutes = parseStrictInt(raw.cleanup_idle_minutes);
    if (idleMinutes === null || idleMinutes < 0) {
      return { ok: false, error: 'Cleanup idle minutes must be an integer of 0 or greater.' };
    }
    return {
      ok: true,
      settings: {
        scrollback_lines: scrollback,
        restore_shells: Boolean(raw.restore_shells),
        restore_agents: Boolean(raw.restore_agents),
        cleanup_automatic: Boolean(raw.cleanup_automatic),
        cleanup_idle_minutes: idleMinutes
      }
    };
  }

  const api = {
    MAX_CHUNK_BYTES,
    bytesToBase64,
    base64ToBytes,
    utf8ToBytes,
    chunkBytes,
    groupSpacesByRepo,
    stateMeta,
    stateLabel,
    diffLineCommentTarget,
    parseSettingsForm
  };

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  }
  root.AtalayaLib = api;
})(typeof globalThis !== 'undefined' ? globalThis : this);
