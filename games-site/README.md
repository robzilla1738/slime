# Slime Games

A place to share, find, vote for and play games made with Slime. "Slime Games" is a working name.

**Putting it online? Follow [GO-LIVE.md](GO-LIVE.md).** It's meant for games.slimelang.org and isn't there yet.

- `web/` is the whole page. It needs no build step.
  - `app.js` draws the pages, `store.js` keeps the data and `home.js` is the front page.
  - `scenes.js` runs what moves: the film, and two scenes that `live.js` draws. None of it listens
    to touches or the wheel, so the page always scrolls. Keep it that way.
  - `numbers.js` is the technology page. Each number says what was measured, and where.
  - `store.js` has two homes behind one shape: the private preview's own database, and the Worker.
- `slime/show/` is the two scenes, written in Slime: the wind the particles follow, and the metal.
  `SLIME=path/to/slime sh slime/build.sh` rebuilds `web/show/`.
- `footage/` says how the film and the frame in layers were made.
- `measurements/race.py` runs the Slime and Rust race on the page of numbers, and `race.json` holds the last run.
- `worker/` is the real site: Clerk email sign-in, D1 for games, votes and comments, R2 for pictures and game files.
- `seed.py` holds the five games the board starts with. No votes or comments are made up.

## Shared games are strangers' code

A game uploaded as a file is served from a second host (`PLAY_HOST`) with a
`sandbox` policy and shown in a sandboxed frame. It gets an origin of its own:
no cookies, no way to read the site, no reach into another game. A game shared
as a link opens on its maker's site. A maker's first game waits until an admin
shows it. Every game has a report button, and `#review` lists what's waiting.
To block someone: `update users set blocked = 1 where login = '...'`.

A sealed game can't save progress in the browser, because `localStorage` needs
an origin. Games that save should be shared as a link.

## Working on it

    npm ci
    npm test

    cp .dev.vars.example .dev.vars
    npm run db:local
    npm run dev                              # http://localhost:8787
    npm run check -- http://localhost:8787   # in a second terminal

`page.mjs` runs the page's real code and `worker.mjs` the Worker's, but neither is a browser. They
can't check layout, real touch or sound, so look at a change on a phone before it goes out.
`live.mjs` asks a running copy for what breaks when it's set up wrong.
