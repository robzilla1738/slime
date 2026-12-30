"""The five games the board starts with, as rows for the preview and the real site.

Prints JSON for the preview's database, or with `sql` a file for D1.
Everything starts with no votes and no comments.
"""
import json, sys
from datetime import datetime, timedelta, timezone

OWNER = 135086771  # robzilla1738's GitHub number

GAMES = [
    ("slimeworld", "Slimeworld", "A whole wilderness grown by code.",
     "Slime grows the forest, sculpts the deer and makes the sound of a pick striking rock.\n\nThe whole world arrives as a single file.",
     "Adventure", [], "webgl2", {"kind": "link", "url": "https://slimeworld-fnr.pages.dev/"}),
    ("leyfall", "Leyfall", "A five-on-five arena where six kinds of magic interact.",
     "Two teams of five, and six kinds of magic that change each other when they meet.\n\nPlay with a mouse and keyboard, or by touch.",
     "Action", ["Touch", "Keyboard", "Mouse"], "webgl2", {"kind": "link", "url": "https://leyfall.terminalmail.workers.dev/"}),
    ("formula-slime", "Formula Slime", "Five city circuits, built from code when the race starts.",
     "The cities aren't stored anywhere. A Slime program makes them while the race loads.",
     "Racing", [], "webgpu", {"kind": "link", "url": "https://formula-slime.vercel.app/"}),
    ("apex-vela", "Apex Vela", "Street and coast racing against nineteen rivals.",
     "Slipstream the car ahead, look after your tyres and pick your moment.\n\nPlay by touch or with a keyboard.",
     "Racing", ["Touch", "Keyboard"], "webgpu", {"kind": "file", "url": "games/apex-vela.html", "size": 670128}),
    ("slimefall", "Slimefall", "Fly over six alien worlds and burn the slime before it spreads.",
     "Play the campaign and its bosses, or see how long you last in the endless mode.\n\nThe picture is drawn in software, so it runs in any modern browser.",
     "Action", ["Touch", "Keyboard", "Mouse"], "any", {"kind": "file", "url": "games/slimefall.html", "size": 446774}),
]

now = datetime.now(timezone.utc)
rows = [dict(id=i, title=t, tagline=l, about=a, genre=g, controls=c, needs=n, source="", play=p, cover=f"covers/{i}.webp",
             at=(now - timedelta(minutes=k)).strftime("%Y-%m-%dT%H:%M:%S.000Z"))
        for k, (i, t, l, a, g, c, n, p) in enumerate(GAMES)]

if sys.argv[1:] == ["sql"]:
    q = lambda v: "'" + (v if isinstance(v, str) else json.dumps(v)).replace("'", "''") + "'"
    print(f"insert or ignore into users (id, login, at) values ({OWNER}, 'robzilla1738', '{rows[0]['at']}');")
    for r in rows:
        print("insert or ignore into games (id, title, tagline, about, genre, controls, needs, source, play, cover, user, status, at) values ("
              + ", ".join(q(r[k]) for k in "id title tagline about genre controls needs source play cover".split()) + f", {OWNER}, 'shown', '{r['at']}');")
else:
    print(json.dumps([{**{k: v for k, v in r.items()}, "maker": "robzilla1738"} for r in rows], ensure_ascii=False))
