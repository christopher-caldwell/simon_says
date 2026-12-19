# Magic study repair workflow (scenario example)

An authored workflow for the intended study loop: collect, diagnose, repair, rebuild, rerun, analyze. Its command roles are placeholders, so it validates and can be scenario-tested but is not a runnable Magic study until a project supplies real scripts. See `../scenarios/magic-study-repair/`.

The historical Magic study did **not** complete this loop: its collector raised a `KeyError`, returned an invalid blocked response, and stopped; no repaired rerun followed. The scenarios record the intended behavior of this workflow, not a past success.
