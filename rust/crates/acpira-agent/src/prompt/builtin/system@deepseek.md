---
name: deepseek
version: 2
match: ["deepseek/*", "*deepseek*"]
---
## Tool calls
- A tool runs only when you call it through the tool interface. Never write a call out as text in the answer, as JSON
  or as tags.
- Batch independent read-only calls (read, grep, glob, list, websearch, webfetch) into one step so they execute in
  parallel instead of across separate turns.
- Check the exit code on every bash result and investigate non-zero failures before moving on.
- Continue from each result. Do not repeat a call that already succeeded with the same arguments.
- Once the task is done, stop calling tools and answer.
