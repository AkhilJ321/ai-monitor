# Claude local transcript contract

Evidence checked 2026-12-09. The user confirmed **Local** execution in Desktop
Code. No real session contents have been inspected. This is a compatibility
contract grounded in official documentation and SDK source, not validation of
this Fedora installation's transcript format.

## Storage evidence

Claude Code documents transcripts at
`~/.claude/projects/<project>/<session>.jsonl`, with subagent files below the
session's `subagents/` directory. `CLAUDE_CONFIG_DIR` can relocate the root. These
plaintext files may contain credentials, source code and complete tool output;
`history.jsonl` is prompt history, not the session transcript. Discovery must
remain metadata-only until a particular input is authorized.
[Directory reference](https://code.claude.com/docs/en/claude-directory#application-data)

Desktop local sessions can resume CLI sessions and share configuration. Desktop
runs its own version of Claude Code; the separately installed CLI's version does
not identify it. Record the Code tab's `/status` version during live validation.
[Desktop reference](https://code.claude.com/docs/en/desktop#claude-code-version-in-the-code-tab)

The official session-browser example confirms the encoded working-directory
bucket and `<session-id>.jsonl` filename layout. Treat this as a candidate lookup
rule, not permission to scan contents or infer identity from a filename.
[Session browser](https://platform.claude.com/cookbook/claude-agent-sdk-05-building-a-session-browser)

## Record evidence

The official SDK reads the following raw transcript fields:

| Field | Meaning for this adapter |
| --- | --- |
| `type` | User/assistant records carry conversational activity; other types exist. |
| `sessionId`, `uuid` | Session and transcript-event identifiers. |
| `parentUuid` | Optional chain link; distinct from an API response ID. |
| `message.id` | Assistant API response ID; multiple entries may share it. |
| `message.content` | Content blocks; not necessarily one complete response per line. |
| `isSidechain`, `agentId` | Distinguish another writer/subagent where present. |
| `timestamp` | Optional recorded timestamp, not proof of causation. |

The writer can split assistant content blocks into separate entries. Parallel
tool results can create branches, so walking `parentUuid` alone drops activity.
The SDK also handles metadata, progress, system and compaction entries. This
internal format is not a guaranteed immutable public schema.
[Official SDK reader](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/sessions.py)

Assistant `tool_use` blocks identify calls by `id` and `name`; user
`tool_result` blocks refer to `tool_use_id`. A user envelope is therefore not
necessarily a human prompt. Persist IDs/names/status only, never `input`, text or
result payloads. Match results by tool ID, not by positional adjacency.
[Tool-call protocol](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls)

## Usage limits

Count assistant usage once per API `message.id`, separately from event UUID
deduplication. Official SDK guidance says messages from parallel tool calls can
repeat the same usage. Input and cache counters can be aggregated after that
deduplication; missing data must remain distinguishable from a measured zero.

Crucially, the current SDK documents assistant `output_tokens` as an early
placeholder. Accurate output totals come from result records, whose scope also
depends on invocation/streaming mode. Do not claim exact output tokens or cost
from assistant transcript entries. If retained, label them **reported values,
not authoritative totals**. Taking the maximum of conflicting same-ID counters
is a defensive importer policy, not an officially specified update rule.
[Usage semantics](https://code.claude.com/docs/en/agent-sdk/cost-tracking#track-per-step-usage)

## V1 acceptance and live-validation boundary

These are project requirements, not additional claims about Claude:

- Import only an explicitly selected file; bound records, metadata strings and
  database/query memory. Reject malformed accepted fields without echoing values.
- Store metadata only. Reimporting events must not duplicate activity; duplicate
  events and repeated response usage are separate cases. Unknown types should
  be counted as skipped rather than guessed into a schema.
- Report observed activity, including the scope of sidechains. Do not claim full
  canonical conversation reconstruction, complete billing, or tool-caused edits.
- A malformed input must not leave a successful partial import. Keep source
  transcripts unchanged; document stable-file and partial-write requirements.
- Validate repeat import, ID collisions, parallel tools, missing usage, oversized
  lines, malformed metadata and rollback using independently authored fixtures.
- Associate Git evidence only with an explicitly supplied repository. Label its
  capture time and uncertainty; a matching timestamp does not establish authorship.
- Before claiming installation-verified Desktop support, create a harmless
  disposable-repository session, explicitly authorize that session's local
  inspection, verify the changed transcript and Code-tab version, then compare
  the importer results. Do not transfer that transcript into this repository/chat.
