create table if not exists users (
  id integer primary key,          -- the GitHub account's number, which never changes
  login text not null,
  blocked integer not null default 0,
  at text not null
);
create table if not exists games (
  id text primary key,
  title text not null, tagline text not null, about text not null,
  genre text not null, controls text not null, needs text not null, source text not null,
  play text not null,              -- {"kind":"link","url"} or {"kind":"file","url" or "key","size"}
  cover text not null,
  user integer not null references users(id),
  status text not null check (status in ('waiting', 'shown')),
  at text not null
);
create index if not exists games_user on games(user, at);
create table if not exists votes (
  game text not null references games(id) on delete cascade,
  user integer not null references users(id),
  at text not null,
  primary key (game, user)
) without rowid;
create table if not exists comments (
  id integer primary key,
  game text not null references games(id) on delete cascade,
  user integer not null references users(id),
  text text not null, at text not null
);
create index if not exists comments_game on comments(game, at);
create index if not exists comments_user on comments(user, at);
create table if not exists reports (
  id integer primary key,
  game text not null references games(id) on delete cascade,
  user integer not null references users(id),
  why text not null, at text not null
);
create index if not exists reports_user on reports(user, at);
