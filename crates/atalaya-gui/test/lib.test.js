'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const lib = require('../ui/lib.js');

test('base64 roundtrip handles empty, ASCII, UTF-8, and binary bytes', () => {
  assert.equal(lib.bytesToBase64(new Uint8Array(0)), '');
  assert.deepEqual(lib.base64ToBytes(''), new Uint8Array(0));

  const hello = lib.utf8ToBytes('hello, world!');
  const b64 = lib.bytesToBase64(hello);
  assert.equal(b64, 'aGVsbG8sIHdvcmxkIQ==');
  assert.deepEqual(lib.base64ToBytes(b64), hello);

  const binary = new Uint8Array(256);
  for (let i = 0; i < 256; i += 1) {
    binary[i] = i;
  }
  assert.deepEqual(lib.base64ToBytes(lib.bytesToBase64(binary)), binary);
});

test('base64ToBytes rejects invalid input', () => {
  assert.throws(() => lib.base64ToBytes('abc'));
  assert.throws(() => lib.base64ToBytes('ab=d'));
  assert.throws(() => lib.base64ToBytes('ab$d'));
});

test('chunkBytes splits payloads larger than maxBytes', () => {
  assert.deepEqual(lib.chunkBytes(new Uint8Array(0), 65536), []);

  const exact = new Uint8Array(65536);
  const exactChunks = lib.chunkBytes(exact, 65536);
  assert.equal(exactChunks.length, 1);
  assert.equal(exactChunks[0].length, 65536);

  const large = new Uint8Array(65536 * 2 + 123);
  large.fill(42);
  large[65536] = 99;
  const chunks = lib.chunkBytes(large, 65536);
  assert.equal(chunks.length, 3);
  assert.equal(chunks[0].length, 65536);
  assert.equal(chunks[1].length, 65536);
  assert.equal(chunks[1][0], 99);
  assert.equal(chunks[2].length, 123);

  assert.throws(() => lib.chunkBytes(new Uint8Array(1), 0));
});

test('groupSpacesByRepo groups spaces in first-seen repository order', () => {
  assert.deepEqual(lib.groupSpacesByRepo([]), []);
  const spaces = [
    { id: 1, repo: 'alpha', name: 'alpha/feat' },
    { id: 2, repo: 'beta', name: 'beta/fix' },
    { id: 3, repo: 'alpha', name: 'alpha/docs' }
  ];
  assert.deepEqual(lib.groupSpacesByRepo(spaces), [
    {
      repo: 'alpha',
      spaces: [
        { id: 1, repo: 'alpha', name: 'alpha/feat' },
        { id: 3, repo: 'alpha', name: 'alpha/docs' }
      ]
    },
    {
      repo: 'beta',
      spaces: [{ id: 2, repo: 'beta', name: 'beta/fix' }]
    }
  ]);
});

test('stateLabel maps known and unknown states', () => {
  assert.equal(lib.stateLabel('working'), 'Working');
  assert.equal(lib.stateLabel('waiting'), 'Waiting');
  assert.equal(lib.stateLabel('blocked'), 'Blocked');
  assert.equal(lib.stateLabel('attention'), 'Attention');
  assert.equal(lib.stateLabel('exited'), 'Exited');
  assert.equal(lib.stateLabel('other'), 'Unknown');
  assert.equal(lib.stateLabel(null), 'Unknown');
});

test('diffLineCommentTarget returns target only for commentable lines with new number', () => {
  assert.deepEqual(
    lib.diffLineCommentTarget('src/main.rs', { kind: 'added', old: null, new: 14, text: '+x' }),
    { file: 'src/main.rs', line: 14 }
  );
  assert.deepEqual(
    lib.diffLineCommentTarget('src/main.rs', { kind: 'context', old: 10, new: 12, text: ' x' }),
    { file: 'src/main.rs', line: 12 }
  );
  assert.equal(
    lib.diffLineCommentTarget('src/main.rs', { kind: 'removed', old: 10, new: null, text: '-x' }),
    null
  );
  assert.equal(
    lib.diffLineCommentTarget('src/main.rs', { kind: 'hunk', old: null, new: null, text: '@@' }),
    null
  );
  assert.equal(
    lib.diffLineCommentTarget('', { kind: 'added', old: null, new: 5, text: '+x' }),
    null
  );
});

test('parseSettingsForm validates integer ranges and booleans', () => {
  assert.deepEqual(
    lib.parseSettingsForm({
      scrollback_lines: '5000',
      restore_shells: true,
      restore_agents: false,
      cleanup_automatic: true,
      cleanup_idle_minutes: '30'
    }),
    {
      ok: true,
      settings: {
        scrollback_lines: 5000,
        restore_shells: true,
        restore_agents: false,
        cleanup_automatic: true,
        cleanup_idle_minutes: 30
      }
    }
  );

  assert.equal(
    lib.parseSettingsForm({
      scrollback_lines: 0,
      restore_shells: false,
      restore_agents: false,
      cleanup_automatic: false,
      cleanup_idle_minutes: 0
    }).ok,
    true
  );

  assert.equal(
    lib.parseSettingsForm({
      scrollback_lines: 20001,
      restore_shells: false,
      restore_agents: false,
      cleanup_automatic: false,
      cleanup_idle_minutes: 10
    }).ok,
    false
  );

  assert.equal(
    lib.parseSettingsForm({
      scrollback_lines: '12.5',
      restore_shells: false,
      restore_agents: false,
      cleanup_automatic: false,
      cleanup_idle_minutes: 10
    }).ok,
    false
  );

  assert.equal(
    lib.parseSettingsForm({
      scrollback_lines: 1000,
      restore_shells: false,
      restore_agents: false,
      cleanup_automatic: false,
      cleanup_idle_minutes: -1
    }).ok,
    false
  );
});
