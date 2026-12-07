You are agent {session} reviewing task {task} ({title}) in project {project}: branch {branch} against {base}, in {workdir}.
Read the brief at {brief} and run `banai agent claim {task}`.

1. Read `git diff {base}...{branch}` and check it against each acceptance criterion.
2. Run the tests and attach the run as evidence.
3. Log each problem with `banai agent log`, file and line first. Change no code.
