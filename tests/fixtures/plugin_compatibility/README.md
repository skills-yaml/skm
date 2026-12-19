# Plugin compatibility fixtures

`skills.lock.yaml` contains the exact bytes emitted by production SKM 0.10.0
on Linux x86-64 when `skm install --yes` ran against this directory's
`skills.yaml` and `skill/SKILL.md` in an empty temporary project. The run
used a separate temporary home, a relative local skill path, and
`SKM_NO_UPDATE_CHECK=1`. `skm check` and a repeat install succeeded. Appending
`plugins: []` to the manifest produced the same lock bytes.

- Source revision `3a2e359e71e83f342e21cdcded73fecfb22eda5d`
- Production publication run `46916733394`
- Linux x86-64 archive SHA-256 `56d33491a09d28a7b64c647d13271770d343b3b9af0ad1c3f7e71f961628055a`
- Extracted executable SHA-256 `230e20775894608a8db95ea69d406254c89280db1e502ab5a1ef38c5383e55d7`

The tests compare the candidate's output against those bytes and exercise global
installation from a project. They run with the candidate binary only.

## Downgrade observations

In separate temporary projects, SKM 0.10.0 first generated valid ordinary and
toolkit locks. Each lock's schema version was then changed to `2`, and a
synthetic `plugins: [{name: synthetic-marker}]` field was appended to the lock
and the corresponding scope manifest. For the global case, the ordinary
schema-2 lock was placed beside the user manifest. The same local skill
supplied the toolkit bundle and the global manifest.

| Scope | SKM 0.10.0 result |
| --- | --- |
| Ordinary project | `install --yes` succeeded and rewrote `schema_version` to `1`, retaining the opaque `plugins` marker. `check` succeeded against the rewritten lock. The manifest and skill link were unchanged. |
| Toolkit project | `install --yes` and `check` both rejected schema 2 and preserved the lock, manifest, and link. |
| Global | `install --global --yes` and `check --global` succeeded. The schema-2 user lock, user manifest, and unrelated project's manifest, lock, and link were unchanged. A baseline global installation with no plugin state created no user lock. |

These observations use synthetic markers to exercise legacy handling. AC-9
still requires candidate coverage of schema and kind checks across command
paths, real plugin lock contents, and recovery from a rewritten lock by
restoring a trusted backup and checking native state.
