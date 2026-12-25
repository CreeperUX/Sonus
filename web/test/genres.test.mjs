// The genres to browse: the ones with the most songs first, at every width (views/search.js).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { bySongs } from '../src/views/search.js';

const lib = (...songs) => ({ trackList: songs.map(([genre, albumId]) => ({ genre, albumId })), albums: new Map(songs.map(([, id]) => [id, { id }])) });

test('the genres with the most songs come first, each with the album of its first song', () => {
  const g = bySongs(lib(['Jazz', 'a'], ['Rock', 'b'], ['—', 'c'], ['Rock', 'd']));
  assert.deepEqual([...g].map(([name, al]) => [name, al.id]), [['Rock', 'b'], ['Jazz', 'a']]);
});

test('genres with as many songs stay in the order of the library', () => {
  const g = bySongs(lib(['Folk', 'a'], ['Ambient', 'b'], ['Rock', 'c'], ['Rock', 'c'], ['Ambient', 'b'], ['Folk', 'a'], ['Jazz', 'd']));
  assert.deepEqual([...g.keys()], ['Folk', 'Ambient', 'Rock', 'Jazz']);
});

test('a song whose album is not known gives its genre no album', () => {
  const some = lib(['Jazz', 'a'], ['Jazz', 'b']);
  some.albums.delete('a');
  assert.equal(bySongs(some).get('Jazz').id, 'b');
});
