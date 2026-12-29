# Languages

Every text Digistiph shows is looked up by a **key** that says what it is, in the file of the language
that's on. The code holds only keys (`t!("player.play")`); the words are here, one file a language:
`en.toml` (English, which has every key) and the translations beside it.

```toml
# sv.toml
[player]
play = "Spela"
[kit]
slot = "Plats {nr}: {name}"                                 # {name}: filled in by the code
not_all = { one = "{count} ljud", other = "{count} ljud" }  # a number's forms
```

`[player]` then `play` is the key `player.play`. A text is looked up in the language's file, then in
English; missing there too, the key itself shows and the log says so. An empty text (`""`) counts as
missing, so a half-done file still works.

**Which language:** `language = "sv"` in `~/.config/digistiph/settings.toml`, else the system's
(`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`: `sv_SE.UTF-8` is `sv`), else English. Digistiph reads it
when it starts.

## Adding a language

Copy `en.toml` to `<code>.toml` (the two-letter code: `de`, `fr`…) and translate the right-hand
sides. Keep every `{name}` as it is (they can move around in the sentence), and the quotes and
punctuation your language uses. Then either:

- **for yourself:** put it in `~/.local/share/digistiph/languages/<code>.toml`. Digistiph reads it at
  start, over a built-in one if there is one (a file of a few keys there changes just those);
- **for everyone:** put it here and add it to `BUILT_IN` in `core/src/lang.rs`. `cargo test` then checks
  it: it reads, has only keys English has, fills the same `{name}`s, and has the number forms its
  language needs.

## Numbers

A text with a number is a table of forms, chosen by `{count}`: `one` and `other` in English and
Swedish; other languages use more (`zero`, `two`, `few`, `many`), by
[CLDR's rules](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html):
Polish has `one`, `few` and `many`, Japanese only `other`. Which form a number takes is `form` in
`core/src/lang.rs`; a language not there uses English's rule. A missing form falls back to `other`.

## Decimal mark

It comes from the system's `LC_NUMERIC`. `[format] decimal_mark` here is only for when the system gives none.

## For the code

Every text goes through `t!("section.key")`, `t!("section.key", name = value)`, or, with a number,
`tn!("section.key", n)` (fills `{count}`). Never a sentence put together from pieces: give the
whole sentence a key, so each language orders it its own way. A key made in the code
(`lang::text(&format!("kind.{k}"), …)`) is fine; add its start to `made` in `src/lang_tests.rs`.
`cargo test` fails on a key the code asks for that English lacks, and on English text no code
asks for.
