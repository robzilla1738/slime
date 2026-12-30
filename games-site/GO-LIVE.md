# Putting Slime Games online

For whoever takes this folder live at **https://games.slimelang.org**: a person, or an agent
working for one. Follow it from the top. Nothing here has been deployed yet, and none of the
Cloudflare or GitHub pieces below exist until you make them.

**The owner** is the person who owns slimelang.org. Steps marked **Owner** are theirs: stop, say
what you need in one or two lines, and wait. Don't do these for them, and don't ask them to send
you a secret.

What you'll end up with:

| Piece | Name | What it holds |
|---|---|---|
| Cloudflare Worker | `slime-games` | the pages and the code behind them |
| Address | `games.slimelang.org` | the site |
| Address | `play.slimelang.org` | games people upload, kept apart from the site on purpose |
| D1 database | `slime-games` | people, games, votes, comments, reports |
| R2 bucket | `slime-games` | pictures and uploaded game files |
| GitHub OAuth app | Slime Games | signing in |

**Leave slimelang.org itself alone.** It runs on the Cloudflare Pages project `slimelang`,
deployed from `main`. This needs no change to its DNS records, its workflow or `main`.

## 0. Try it on your own computer

Needs Node 22.19 or newer and Python 3. Run everything from this folder, `games-site/`.

```sh
npm ci
npm test                          # 24 checks, all "ok"
cp .dev.vars.example .dev.vars
npm run db:local
npm run dev                       # leave running, http://localhost:8787
npm run check -- http://localhost:8787     # in a second terminal, 7 checks
```

Open http://localhost:8787 and look at every page on a wide window and a narrow one. Signing in
won't work here: it needs the real address. If something is off, fix it before going on.

Wrangler may suggest installing another tool called `cf`. This doesn't need it.

## 1. Find the right Cloudflare account

1. `npx wrangler whoami`. If it isn't signed in: **Owner** runs `npx wrangler login` and approves it
   in their browser.
2. slimelang.org has to be a site ("zone") in that Cloudflare account, because Cloudflare makes the
   two addresses itself. Check where the domain's DNS lives: `dig +short NS slimelang.org`. Names
   ending in `ns.cloudflare.com` mean Cloudflare.
3. If `whoami` lists more than one account, use the one that holds slimelang.org. If you can't tell
   which, ask the owner. Then `export CLOUDFLARE_ACCOUNT_ID=<that id>`, so every command below uses it.

**Stop here if the DNS isn't on Cloudflare.** Moving a domain's name servers can take slimelang.org
down, so it's the owner's decision. Tell them that games.slimelang.org needs it with this setup.

**Stop too if `games` or `play` already has a DNS record.** `dig +short games.slimelang.org` and
`dig +short play.slimelang.org` should both print nothing. If one doesn't, ask what it's for.

## 2. Make the database and the bucket

```sh
npx wrangler d1 create slime-games
npx wrangler r2 bucket create slime-games
```

- If they exist already, use them only if they were made for this site. `npx wrangler d1 list` and
  `npx wrangler r2 bucket list` show what's there.
- Put the `database_id` that the first command prints into `wrangler.jsonc`, in place of `FILL_IN`. It isn't a secret,
  so commit it on this branch. After that, `npm run db:local` has to run again for a local copy. If wrangler offers to change the file itself, say no: the entry is already there.
- **Owner:** if the second command says R2 isn't turned on, they turn it on in the Cloudflare
  dashboard under R2. Cloudflare asks for a payment method there, even for free use.

## 3. Owner: make the GitHub sign-in

They go to https://github.com/settings/developers, then **OAuth Apps**, then **New OAuth App**:

| Field | Value |
|---|---|
| Application name | `Slime Games` |
| Homepage URL | `https://games.slimelang.org` |
| Authorization callback URL | `https://games.slimelang.org/auth/callback` |

Leave Device Flow off. They register it, then press **Generate a new client secret** and keep that
page open for the next step. The site asks GitHub for no permissions: it sees a public
profile and nothing else.

## 4. Put the three secrets in Cloudflare

They live only in the Worker's settings. Never in a file, a commit, a chat or a command's text.

```sh
openssl rand -base64 32 | npx wrangler secret put SESSION_KEY
```

**Owner** runs these two in their own terminal, in this folder, with the same
`CLOUDFLARE_ACCOUNT_ID` set, and pastes each value when asked:

```sh
npx wrangler secret put GITHUB_ID        # the Client ID
npx wrangler secret put GITHUB_SECRET    # the client secret
```

The first time, wrangler says there's no Worker called `slime-games` and offers to make one. Say yes.
`npx wrangler secret list` should then show all three names.

## 5. Fill the database

Do this on the day you go live. The five first games are dated when this runs, and the front
page shows this week's games first.

```sh
npm run db:live
```

It makes the tables and adds Slimeworld, Leyfall, Formula Slime, Apex Vela and Slimefall, with no
votes. Running it twice changes nothing.

## 6. Deploy

```sh
npx wrangler deploy --dry-run     # should list DB, STORE, ASSETS and three variables
npm run deploy
```

This also makes both addresses and their certificates. A new address can take a few minutes to
answer. The deploy makes the site public at once.

## 7. Check it

```sh
npm run check                     # 8 checks against the real addresses
```

Then someone has to look, because no script can. This site had not been opened in a real browser
or on a real phone when this was written, so this step matters.

- [ ] On an iPhone: the film behind the title plays, and every page scrolls from top to bottom.
- [ ] The metal S on the front page moves, stays smooth, and its three sliders work.
- [ ] Nothing runs off the side of the screen, on a phone or a wide window.
- [ ] Apex Vela and Slimefall start inside the site. The other three open their own sites.
- [ ] **Owner:** sign in with GitHub, vote for a game, reload, and see the vote still there.
- [ ] **Owner:** share a small test game as an HTML file, play it, then delete it from its page.
      It should run from `play.slimelang.org`.

If something fails: `npx wrangler tail` shows errors as they happen.

| What you see | Usually |
|---|---|
| GitHub says the redirect address doesn't match | the callback in step 3 has a typo |
| Signing in comes back signed out | `GITHUB_SECRET` is wrong. Put it again |
| "Something broke on our side" on the board | step 5 didn't run, or `database_id` is wrong |
| The address doesn't answer | wait ten minutes, then look at the Worker's Domains in the dashboard |

## Undoing it

- **A bad new version:** `npx wrangler rollback` puts the one before back in seconds. It
  doesn't touch the database.
- **Bad data:** `npx wrangler d1 time-travel info slime-games`, then `restore` with a time. It throws
  away everything after that time, so ask the owner first.
- **Take the site down:** `npx wrangler delete` removes the Worker and both addresses. The database
  and the bucket stay. Ask the owner first.
- **Sign everyone out:** put a new `SESSION_KEY`.

## Looking after it

- Whoever has the GitHub number in `ADMINS` in `wrangler.jsonc` runs the site. It's robzilla1738's. A person's
  first game waits until an admin allows it, at `https://games.slimelang.org/#review`.
- To block someone:
  `npx wrangler d1 execute slime-games --remote --command "update users set blocked = 1 where login = '...'"`
- Uploaded games are strangers' code. They run sealed on `play.slimelang.org`. Don't move them to the
  main address, and don't loosen the `sandbox` rule in `worker/index.js`.

## Limits and cost

It's built to fit Cloudflare's free plan, and has never run there. Every file a page loads
counts as one request, about 25 for a first visit, and the free plan stops at 100,000 a day. A
game file near the 20 MB limit may need more processing time than the free plan gives. If uploads fail or the site gets busy, the fix is the paid Workers plan. That costs money each month, so it's
the owner's choice.

Pictures, films and fonts are kept by browsers for a day. If you replace one, give it a new name.
