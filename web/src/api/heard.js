// How long songs were really heard here (rule T10 of docs/experience/README.md; docs/protocol/connect.md, Plays). A song
// counts as played when half of it, or 4 minutes, sounded: with Sonus Connect the server counts, by what the devices say
// they heard; otherwise this client does. Pure: api/subsonic.js looks at its <audio> element a few times a second and says
// here where it is; what is jumped over, waiting for data and pauses do not add up, playing muted does.

const LONG = 240_000; // ms: enough of any song, and of one whose length nobody knows
const KEPT = 5;       // the play that is on and the four before it: as many as the server still takes something for
const SLACK = 0.1;    // s: the element's position and the clock are not read at the very same moment

/** Heard long enough to count as played. */
export const enough = (ms, durationMs) => ms >= Math.min(LONG, durationMs > 0 ? durationMs / 2 : LONG);

export function createHeard({ clock = () => performance.now(), now = Date.now, run = newRun() } = {}) {
  let plays = [], current = null, last = null;
  return {
    /** This start of the client: after a reload its time begins at 0 again, and the server adds both. */
    run,
    /** The play that is on: { play (the session's number, null: none), trackId, ms, at (when it was first heard), counted }. */
    get current() { return current; },
    /** The song that sounds from now on belongs to this play. With a number it goes on where that play was (playback came
     *  back to this device, say); without one it is a new play each time. */
    begin(trackId, play = null) {
      current = (play === null ? null : plays.find(p => p.play === play && p.trackId === trackId)) ?? { play, trackId, ms: 0, said: 0, at: null, counted: false };
      plays = [...plays.filter(p => p !== current), current].slice(-KEPT);
    },
    /** Nothing sounds here any more. */
    leave() { current = null; },
    /** Where the sound is: `source` names what plays (another one, or the same loaded anew, is not a jump), `position` in s.
     *  Paused at both looks, only a jump can have moved it. */
    sample(source, position, { rate = 1, paused = false } = {}) {
      const t = clock(), was = last;
      last = { source, position, paused, t };
      if (!current || was?.source !== source || (was.paused && paused)) return;
      const s = Math.min(position - was.position, ((t - was.t) / 1000 + SLACK) * rate); // no more than the time that went by
      if (!(s > 0)) return;
      current.at ??= Math.round(now() - s * 1000);
      current.ms += s * 1000;
    },
    /** The plays of the session of which the server has not been told everything. */
    untold: () => plays.filter(p => p.play !== null && Math.round(p.ms) > p.said),
    /** What a report says of a play (all in all, so saying it again changes nothing); `told` once it was sent. */
    saying: p => ({ play: p.play, trackId: p.trackId, ms: Math.round(p.ms), run }),
    told(p, saying) { p.said = Math.max(p.said, saying.ms); },
  };
}

function newRun() { return Array.from(globalThis.crypto.getRandomValues(new Uint8Array(9)), b => b.toString(36).padStart(2, '0')).join(''); }
