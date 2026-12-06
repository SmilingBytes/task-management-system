//! Command-line grammar.

use clap::{Args, Parser, Subcommand};
use clap_complete::Shell as CompletionShell;

#[derive(Debug, Parser)]
#[command(
    name = "banai",
    version,
    about = "Task management for humans and AI agents",
    long_about = "Task management for humans and AI agents.\n\nRun without a command to open the TUI. Every command accepts --json.\n\nExit status: 0 ok · 1 failure · 2 bad input · 3 not found · 4 not allowed in the current state · 5 claim conflict or claim lost · 6 tmux or agent runner not installed"
)]
pub struct Cli {
    /// Print machine-readable JSON instead of text
    #[arg(long, global = true)]
    pub json: bool,
    /// Database file (default: $XDG_DATA_HOME/banai/banai.db)
    #[arg(long, global = true, value_name = "FILE")]
    pub db: Option<String>,
    /// Configuration file (default: $XDG_CONFIG_HOME/banai/config.toml)
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<String>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Open the terminal UI (the default)
    Tui,
    /// Manage projects
    #[command(subcommand)]
    Project(ProjectCmd),
    /// Manage tasks
    #[command(subcommand)]
    Task(TaskCmd),
    /// Start agents on a task inside tmux
    Run(RunArgs),
    /// Resume stopped or stale agents of a task
    Resume {
        task: String,
        /// Sessions to resume (default: every resumable or running one)
        sessions: Vec<String>,
        /// Text for the agents: added to a restarted agent's prompt, typed
        /// into a running one. A running agent is attached to afterwards.
        #[arg(short, long)]
        prompt: Option<String>,
    },
    /// Attach your terminal to a running agent; several open side by side
    Attach {
        /// Sessions to attach to; two or more open in one split window
        #[arg(required_unless_present = "task")]
        sessions: Vec<String>,
        /// Every running agent of this task, side by side
        #[arg(long, conflicts_with = "sessions")]
        task: Option<String>,
    },
    /// Open any past agent in its own conversation to prompt it, whatever its
    /// state or its task's stage, or watch it read-only (`banai agents` lists them all)
    Reopen {
        session: String,
        /// Print its conversation read-only instead: nothing is started or created
        #[arg(long)]
        watch: bool,
    },
    /// Stop a running agent (it stays resumable)
    Stop {
        session: String,
        #[arg(short, long, default_value = "")]
        message: String,
    },
    /// List agent sessions
    Agents {
        /// Only this task
        #[arg(long)]
        task: Option<String>,
    },
    /// List the starting prompts new agents can be given
    Prompts,
    /// Show what a task's branch changes
    Diff {
        task: String,
        /// Print the full patch instead of the summary
        #[arg(long)]
        patch: bool,
    },
    /// Approve a task in Review (moves it to Done)
    Approve {
        task: String,
        /// Also merge the branch into the base branch locally (never pushes)
        #[arg(long)]
        merge: bool,
        #[arg(short, long)]
        message: Option<String>,
    },
    /// Send a task in Review back with feedback, optionally to chosen agents
    Reject {
        task: String,
        /// What needs to change
        #[arg(short, long)]
        message: String,
        /// Stage to send it to: in-progress runs the chosen agents now; ready
        /// and backlog save the choice for `banai feedback <task> --run`
        #[arg(long, default_value = "in-progress")]
        stage: String,
        /// Earlier agent session to hand the feedback to, keeping its
        /// conversation (typed into its terminal when that is still open); repeatable
        #[arg(long, value_name = "SESSION")]
        resume: Vec<String>,
        /// Earlier agent session to restart with a fresh conversation; repeatable
        #[arg(long, value_name = "SESSION")]
        restart: Vec<String>,
        /// New agent to start with the feedback, as role[:stack][:model][@runner][#prompt] (stack only on full-stack tasks); repeatable
        #[arg(long = "new", value_name = "ROLE:STACK[:MODEL][@RUNNER][#PROMPT]")]
        new_agents: Vec<String>,
    },
    /// Show review feedback dispatches of a task, or run the open one
    Feedback {
        task: String,
        /// Deliver the saved feedback to the agents chosen for it
        #[arg(long)]
        run: bool,
    },
    /// Show the audit trail of a task
    Audit { task: String },
    /// Show token usage and estimated cost
    Usage {
        /// One task (default: all tasks with usage)
        task: Option<String>,
        /// Do not read the runners' transcripts first
        #[arg(long)]
        no_collect: bool,
    },
    /// Print the brief an agent works from
    Brief {
        /// Task id (default: $BANAI_TASK)
        #[arg(env = "BANAI_TASK")]
        task: String,
        /// Address the brief to this agent session
        #[arg(long = "as", env = "BANAI_AGENT", value_name = "SESSION")]
        agent: Option<String>,
    },
    /// Commands for AI agents
    #[command(subcommand)]
    Agent(AgentCmd),
    /// Print the merged configuration
    #[command(name = "config")]
    PrintConfig {
        /// List every action with its keys
        #[arg(long, conflicts_with_all = ["icons", "default"])]
        keys: bool,
        /// List every icon in its three tiers
        #[arg(long, conflicts_with = "default")]
        icons: bool,
        /// Print the built-in defaults, with comments
        #[arg(long)]
        default: bool,
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Print shell completions
    Completions { shell: CompletionShell },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Print one setting, such as time.timezone or prompts.default
    Get { key: String },
    /// Change one setting or starting prompt template in the configuration
    /// file; the result is checked before it is saved
    #[command(
        after_help = "Examples:\n  banai config set time.timezone Europe/Berlin\n  banai config set time.time_format 12h\n  banai config set time.date_format %d/%m/%Y\n  banai config set prompts.hotfix \"$(cat hotfix.md)\""
    )]
    Set { key: String, value: String },
}

#[derive(Debug, Subcommand)]
pub enum ProjectCmd {
    /// Create a project
    Add {
        name: String,
        #[arg(short, long, default_value = "")]
        description: String,
        /// backend, frontend, fullstack or standalone (default: from the paths given)
        #[arg(long)]
        stack: Option<String>,
        /// Path of the repository of a standalone project (or monorepo)
        #[arg(long, value_name = "PATH")]
        path: Option<String>,
        /// Path of the backend repository
        #[arg(long, value_name = "PATH")]
        backend: Option<String>,
        /// Path of the frontend repository
        #[arg(long, value_name = "PATH")]
        frontend: Option<String>,
        /// Branch that task branches start from and merge into
        #[arg(long, value_name = "BRANCH")]
        base: Option<String>,
        /// Extra metadata, repeatable
        #[arg(long = "meta", value_name = "KEY=VALUE")]
        meta: Vec<String>,
        /// Make task worktrees with Worktrunk (`wt`): auto (on when wt is installed), on or off
        #[arg(long, value_name = "auto|on|off", default_value = "auto")]
        worktrunk: String,
    },
    /// Change a project
    Edit {
        project: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(short, long)]
        description: Option<String>,
        /// backend, frontend, fullstack or standalone
        #[arg(long)]
        stack: Option<String>,
        /// Repository path of a standalone project ("" clears it)
        #[arg(long, value_name = "PATH")]
        path: Option<String>,
        /// Backend repository path ("" clears it)
        #[arg(long, value_name = "PATH")]
        backend: Option<String>,
        /// Frontend repository path ("" clears it)
        #[arg(long, value_name = "PATH")]
        frontend: Option<String>,
        #[arg(long, value_name = "BRANCH")]
        base: Option<String>,
        #[arg(long = "meta", value_name = "KEY=VALUE")]
        meta: Vec<String>,
        #[arg(long = "unset-meta", value_name = "KEY")]
        unset_meta: Vec<String>,
        /// Make task worktrees with Worktrunk (`wt`): auto, on or off
        #[arg(long, value_name = "auto|on|off")]
        worktrunk: Option<String>,
        #[arg(long, conflicts_with = "restore")]
        archive: bool,
        #[arg(long)]
        restore: bool,
    },
    /// List projects
    List {
        /// Include archived projects
        #[arg(long)]
        all: bool,
    },
    /// Show one project
    Show { project: String },
}

#[derive(Debug, Args)]
pub struct TaskFields {
    /// feature, fix, hotfix, refactor, chore, docs, test or perf
    #[arg(short = 't', long = "type", value_name = "TYPE")]
    pub kind: Option<String>,
    /// backend, frontend or full-stack
    #[arg(short, long)]
    pub stack: Option<String>,
    /// low, normal, high or urgent
    #[arg(long)]
    pub priority: Option<String>,
    /// Preferred AI model ("" clears it)
    #[arg(long)]
    pub model: Option<String>,
    /// External link ("" clears it)
    #[arg(long, value_name = "URL")]
    pub link: Option<String>,
    /// Git branch (default: <type>/t-<id>-<slug>)
    #[arg(long)]
    pub branch: Option<String>,
    #[arg(short, long)]
    pub description: Option<String>,
    #[arg(long)]
    pub goal: Option<String>,
    #[arg(long)]
    pub constraints: Option<String>,
    /// Definition of done
    #[arg(long)]
    pub dod: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum TaskCmd {
    /// Create a task
    Add {
        title: String,
        #[arg(short, long)]
        project: String,
        #[command(flatten)]
        fields: TaskFields,
        /// Acceptance criterion, repeatable
        #[arg(short = 'c', long = "criterion", value_name = "TEXT")]
        criteria: Vec<String>,
        /// Create in Ready instead of Backlog
        #[arg(long)]
        ready: bool,
    },
    /// Change a task
    Edit {
        task: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(short, long)]
        project: Option<String>,
        #[command(flatten)]
        fields: TaskFields,
    },
    /// List tasks
    List {
        #[arg(short, long)]
        project: Option<String>,
        #[arg(long)]
        stage: Option<String>,
        #[arg(long)]
        stack: Option<String>,
        /// Match title, branch or id
        #[arg(long)]
        search: Option<String>,
        /// Include archived tasks
        #[arg(long)]
        all: bool,
    },
    /// Show a task with criteria, agents, evidence and notes
    Show { task: String },
    /// Move a task to backlog, ready, in-progress or review
    Move { task: String, stage: String },
    /// Mark a task as blocked
    Block {
        task: String,
        /// Why it is blocked
        #[arg(short, long)]
        message: String,
    },
    /// Clear the blocked flag
    Unblock { task: String },
    /// Set progress by hand (0-100)
    Progress { task: String, percent: i64 },
    /// Archive (cancel) a task
    Archive { task: String },
    /// Restore an archived task
    Restore { task: String },
    /// Manage acceptance criteria
    #[command(subcommand)]
    Criterion(CriterionCmd),
    /// Add a note
    Note { task: String, text: String },
    /// Create the task branch in its repositories
    Branch {
        task: String,
        /// Also check the branch out in the repository itself
        #[arg(long)]
        checkout: bool,
        /// Give the branch a work tree of its own (Worktrunk or git worktree,
        /// per the project's setting), as `banai run` does
        #[arg(long, conflicts_with = "checkout")]
        worktree: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum CriterionCmd {
    /// Add a criterion
    Add { task: String, text: String },
    /// Remove criterion number N
    Rm { task: String, number: u32 },
    /// Tick criterion number N
    Check { task: String, number: u32 },
    /// Untick criterion number N
    Uncheck { task: String, number: u32 },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    pub task: String,
    /// Agent to start as role[:stack][:model][@runner][#prompt] (stack only on full-stack tasks), repeatable (e.g. dev:be:opus@claude#tests-first)
    #[arg(short, long = "agent", value_name = "ROLE:STACK[:MODEL][@RUNNER][#PROMPT]")]
    pub agents: Vec<String>,
    /// Agent runner for agents that do not name one with @runner (default: the task's saved runner, then agent.default_runner)
    #[arg(long)]
    pub runner: Option<String>,
    /// Starting prompt for agents that do not name one with #prompt (default: agent.default_prompt); `banai prompts` lists them
    #[arg(long, value_name = "NAME")]
    pub prompt: Option<String>,
    /// If the task branch already exists, use it and its worktree without asking
    #[arg(long, conflicts_with = "new_branch")]
    pub reuse: bool,
    /// If the task branch already exists, leave it and start on a new `<branch>-<n>`
    #[arg(long)]
    pub new_branch: bool,
    /// File every started agent gets in its first prompt, repeatable; .exe and .deb are refused
    #[arg(long = "file", value_name = "PATH")]
    pub files: Vec<String>,
}

#[derive(Debug, Args)]
pub struct Identity {
    /// Your agent session name (default: $BANAI_AGENT)
    #[arg(long = "as", env = "BANAI_AGENT", value_name = "SESSION")]
    pub agent: String,
}

#[derive(Debug, Subcommand)]
pub enum AgentCmd {
    /// List tasks you could pick up, most urgent first
    Next {
        #[arg(short, long)]
        project: Option<String>,
        /// Only tasks with an open be or fe side
        #[arg(long)]
        stack: Option<String>,
    },
    /// Take a task
    Claim {
        /// Task id (default: $BANAI_TASK)
        #[arg(env = "BANAI_TASK")]
        task: String,
        /// Full session name; otherwise built from --role and --stack
        #[arg(long = "as", env = "BANAI_AGENT", value_name = "SESSION")]
        agent: Option<String>,
        #[arg(long)]
        role: Option<String>,
        /// be or fe (needed for full-stack tasks)
        #[arg(long)]
        stack: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Say you are still working
    Heartbeat {
        #[command(flatten)]
        id: Identity,
        #[arg(short, long)]
        message: Option<String>,
    },
    /// Report progress (0-100)
    Progress {
        percent: i64,
        #[command(flatten)]
        id: Identity,
        #[arg(short, long)]
        message: Option<String>,
    },
    /// Append a line to the execution log
    Log {
        message: String,
        #[command(flatten)]
        id: Identity,
        /// info, warn or error
        #[arg(long, default_value = "info")]
        level: String,
    },
    /// Record a decision and why you made it
    Decide {
        text: String,
        #[command(flatten)]
        id: Identity,
    },
    /// Attach proof of completion or a verification result
    Evidence {
        #[command(flatten)]
        id: Identity,
        /// test, command, file, link or note
        #[arg(long, default_value = "command")]
        kind: String,
        #[arg(long)]
        title: String,
        /// Run this command now and record its real output and exit status
        #[arg(long, value_name = "COMMAND", conflicts_with_all = ["body", "passed", "failed"])]
        run: Option<String>,
        /// Output, path, URL or free text
        #[arg(long)]
        body: Option<String>,
        /// The check passed (self-reported)
        #[arg(long, conflicts_with = "failed")]
        passed: bool,
        /// The check failed (self-reported)
        #[arg(long)]
        failed: bool,
    },
    /// Tick an acceptance criterion
    Criterion {
        number: u32,
        #[command(flatten)]
        id: Identity,
        /// Untick it instead
        #[arg(long)]
        undo: bool,
    },
    /// Report token usage (for runners banai cannot read usage from)
    Usage {
        #[command(flatten)]
        id: Identity,
        #[arg(long)]
        model: String,
        #[arg(long, default_value_t = 0)]
        input: u64,
        #[arg(long, default_value_t = 0)]
        output: u64,
        /// Tokens written to the cache (5-minute lifetime)
        #[arg(long, default_value_t = 0)]
        cache_write: u64,
        /// Tokens written to the cache (1-hour lifetime)
        #[arg(long, default_value_t = 0)]
        cache_write_1h: u64,
        /// Tokens read from the cache
        #[arg(long, default_value_t = 0)]
        cache_read: u64,
        /// Id of the model response; reporting the same id again replaces it
        #[arg(long = "id", value_name = "MESSAGE_ID")]
        message_id: Option<String>,
    },
    /// Hand your work over for human review
    Submit {
        #[command(flatten)]
        id: Identity,
        /// Summary of what you did
        #[arg(short, long)]
        message: String,
    },
    /// Give the task back without finishing
    Release {
        #[command(flatten)]
        id: Identity,
        #[arg(short, long, default_value = "")]
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn grammar_is_consistent() {
        Cli::command().debug_assert();
    }
}
