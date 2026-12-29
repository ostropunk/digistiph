# Names in the code

A good name saves everyone who reads the code from looking things up. This is the test for each name: **someone who
sees only the name, where it is used, can say what it is or does.**

## The rules

- **A function's name says what it does, and to what:** `export_sounds`, not `export`. If it returns something, the
  name says what: `free_folder_name`.
- **A yes or no starts with `is_`, `has_`, `can_`** or another verb like them. Asking never changes anything.
- **A constant says what it limits, and its unit** if the type doesn't: `MAX_SOUND_SECS`.
- **A type says what it is:** `ExportResult`, not `Done`.
- **A variable says what it holds:** `sound`, not `one`, and `sound_ids`, not `all`. This is also true in short
  closures. Only these are short: `x` and `y`, `i` for a counter, `e` for an error, `conn` for the connection to the
  library, and `w` for the window in the files of `src/window`.
- **No metaphors.**

A test in `src/lang_tests.rs` refuses the words that say least, such as `what` and `done`.

## One thing, one word

Many ordinary words mean something of their own to a musician. Use them only for that.

| For | The word |
| --- | --- |
| A file with sound in it | `sound`. A `sample` is one number in it, and a `frame` one for each channel |
| A kit or a pack in the library | `collection`. A `CollectionItem` is a sound in it |
| One of a kit's 16 places | `slot`. In a kit or a pack: `position` |
| A pack that comes in a zip file | `UnpackedPack`, `WaitingZip` |
| Files that show as one sound | `group`, and each of them is a `member` |
| A group with a file for each note | `multisample` |
| Instrument, genre or type | `Category`. With machines, tags and formats too: `Facet` |
| A drum machine or synth that sounds come from | `machine` |
| What a kit is made for | `sampler`. Each kind has a `SamplerModel` |
| The user's empty project for a sampler | `template`. A `pattern` would be a sequence |
| A key that plays a sound | `key`, `KeyPress`. What the library or the settings call something: `saved_name` |
| A key that is pressed for a command | `Shortcut` |
| A folder of the user's that is in the library | `root` |
| A folder that is on a disk that isn't there | `unavailable` |
| How a sound looks | `shape`; its lines are the `outline` |
| What shows in the list or as a tile | `ShownItem` |
| Kept in memory for a while | `cache`, `cached` |
| Tell the user | `show_message`, `report_…` for how work went |
| The most of something | `MAX_…` |

## Names that others see

A new name for one of these breaks something that a user has written or saved: the tables and columns of the library,
the settings in `settings.toml`, the commands, the samplers' saved names, and the keys in the language files.
