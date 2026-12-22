# Team brief

Use this workflow for a short, local Markdown brief based on a question or text you supply. It sends the task to live providers and uses your signed-in accounts. Use the [offline demo](../fanout-offline/README.md) to test coordination without provider calls.

Choose one to six workers and whether peers can message each other. The default is two workers with peer messages enabled. The coordinator always remains available for clarification.

GPT-6 Luna plans the sections. Odd-numbered workers use Luna and even-numbered workers use Claude Haiku. Each writes one numbered Markdown file. Simon checks the changed paths and section sizes before assembling the accepted sections in order into `research.md`. The assembly step does not fact-check, edit for style or enforce a total word count.

Copy this directory into its own clean Git project and commit the files. Put `simon-says`, `codex` and `claude` on PATH. Supply a plain task or JSON in a file outside the project using `--context /path/to/task`. For example, the file can contain

```json
{"simon_fanout":{"workers":2,"peers":true},"task":"Outline a book sorting workshop. Include a timed agenda and a quality check."}
```
