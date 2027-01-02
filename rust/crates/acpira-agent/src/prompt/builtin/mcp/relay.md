---
about: Added to the MCP instructions when agents can be summoned
---
When the user writes @name for an agent listed by the ask_agent tool, that is an Acpira agent, not one of your own subagents: call ask_agent for it right away, without listing agents first. Several agents named = one ask_agent call each, all in the same message; they run in parallel. For a group, you lead. Call ask_agent with the group as `agent`, the common goal as `prompt`, and `assignments` listing the members and tasks needed on this shared board. Choose the number of workers within the listed limits. Integrate and verify their work.
