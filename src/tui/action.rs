//! Every bindable action, declared once. The keymap, the configuration
//! parser, the help screen and the command palette all read this table.

macro_rules! actions {
    ($( $variant:ident => ($name:literal, $group:literal, [$($key:literal),*], $desc:literal) ),+ $(,)?) => {
        /// Something the user can ask the TUI to do.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Action { $($variant),+ }

        impl Action {
            /// Every action, in the order the help screen lists them.
            pub const ALL: &'static [Action] = &[$(Action::$variant),+];

            /// Name used in the `[keys]` table of the configuration.
            pub fn name(self) -> &'static str {
                match self { $(Action::$variant => $name),+ }
            }

            /// Heading the action is listed under in the help screen.
            pub fn group(self) -> &'static str {
                match self { $(Action::$variant => $group),+ }
            }

            /// Keys bound when the configuration says nothing.
            pub fn default_keys(self) -> &'static [&'static str] {
                match self { $(Action::$variant => &[$($key),*]),+ }
            }

            pub fn description(self) -> &'static str {
                match self { $(Action::$variant => $desc),+ }
            }

            pub fn from_name(name: &str) -> Option<Action> {
                match name { $($name => Some(Action::$variant),)+ _ => None }
            }
        }
    };
}

actions! {
    Down => ("down", "Move", ["j", "down"], "Move down"),
    Up => ("up", "Move", ["k", "up"], "Move up"),
    Left => ("left", "Move", ["h", "left"], "Previous column or tab"),
    Right => ("right", "Move", ["l", "right"], "Next column or tab"),
    Top => ("top", "Move", ["g g", "home"], "Jump to the first item"),
    Bottom => ("bottom", "Move", ["G", "end"], "Jump to the last item"),
    HalfDown => ("half-down", "Move", ["ctrl-d", "pagedown"], "Scroll half a page down"),
    HalfUp => ("half-up", "Move", ["ctrl-u", "pageup"], "Scroll half a page up"),
    NextTab => ("next-tab", "Move", ["tab"], "Next tab or field"),
    PrevTab => ("prev-tab", "Move", ["shift-tab"], "Previous tab or field"),
    Open => ("open", "Move", ["enter"], "Open the selected item"),
    Back => ("back", "Move", ["esc", "q"], "Close, go back to the board, or quit from it"),

    ViewBoard => ("view-board", "Views", ["1"], "Tasks, as a board"),
    ViewReview => ("view-review", "Views", ["2"], "Review queue"),
    ViewAgents => ("view-agents", "Views", ["3"], "Agents"),
    ViewProjects => ("view-projects", "Views", ["4"], "Projects"),
    ViewConfig => ("view-config", "Views", ["5"], "Configuration: settings, templates, date and time"),
    ToggleView => ("toggle-view", "Views", ["v"], "Switch between board and list; in the agents view, only working agents and those that need you, or all"),
    NeedsYou => ("needs-you", "Views", ["!"], "Agents that need you: a question to answer or a permission to approve; in the agents view, back to all"),
    PickProject => ("pick-project", "Views", ["p"], "Filter by project"),
    Search => ("search", "Views", ["/"], "Search tasks (agents or settings in their views)"),
    Filter => ("filter", "Views", ["f"], "Filter by stack (agents by status or task, settings by category or changed)"),
    Sort => ("sort", "Views", ["S"], "Change the sort order (sort and group in the agents view)"),

    New => ("new", "Task", ["n"], "New task, project or note"),
    Edit => ("edit", "Task", ["e"], "Edit the selected task or project"),
    FollowUp => ("follow-up", "Task", ["N"], "New follow-up task linked to the selected one"),
    Duplicate => ("duplicate", "Task", ["C"], "New task copied from the selected one"),
    StageNext => ("stage-next", "Task", [">"], "Move to the next stage"),
    StagePrev => ("stage-prev", "Task", ["<"], "Move to the previous stage"),
    MoveTo => ("move-to", "Task", ["m"], "Move to a chosen stage"),
    NextTask => ("next-task", "Task", ["J"], "Task details: open the next task in the same stage"),
    PrevTask => ("prev-task", "Task", ["K"], "Task details: open the previous task in the same stage"),
    NextStageTask => ("next-stage-task", "Task", ["]"], "Task details: open the first task of the next stage that has one"),
    PrevStageTask => ("prev-stage-task", "Task", ["["], "Task details: open the first task of the previous stage that has one"),
    ToggleBlock => ("toggle-block", "Task", ["b"], "Block or unblock"),
    AddCriterion => ("add-criterion", "Task", ["c"], "Add an acceptance criterion"),
    ToggleCriterion => ("toggle-criterion", "Task", ["space"], "Tick a criterion; in the agents view, mark an agent"),
    CopyId => ("copy-id", "Task", ["y y"], "Copy the task id"),
    CopyBranch => ("copy-branch", "Task", ["y b"], "Copy the branch name"),
    OpenLink => ("open-link", "Task", ["o"], "Open the external link"),
    Terminal => ("terminal", "Task", ["t"], "Shells in the task's worktrees, one per side, side by side; they keep running when you leave"),
    Archive => ("archive", "Task", ["d d"], "Archive the task"),

    StartAgents => ("start-agents", "Agents", ["s"], "Start agents on the task"),
    Resume => ("resume", "Agents", ["R"], "Resume conversation: stopped agents resume the task, finished ones continue their conversation"),
    Attach => ("attach", "Agents", ["A"], "Attach to the agent's terminal (marked agents side by side)"),
    StopAgent => ("stop-agent", "Agents", ["X"], "Stop agent: one, or all running, working and stale ones"),
    WatchAgent => ("watch", "Agents", ["W"], "Watch an agent's conversation read-only: no tokens, nothing changes"),
    FollowLog => ("follow-log", "Agents", ["F"], "Follow the execution log"),

    Approve => ("approve", "Review", ["a"], "Approve (and optionally merge)"),
    RequestChanges => ("request-changes", "Review", ["r"], "Send back with feedback"),
    Diff => ("diff", "Review", ["D"], "Show what the branch changes"),

    ToggleDetails => ("details", "Transcript", ["x"], "Watching a conversation: show or hide thinking and tool output"),
    ToggleLive => ("live", "Transcript", ["L"], "Watching a conversation: refresh it live as the agent works, or stop"),
    ZoomPane => ("zoom", "Transcript", ["z"], "Watching side by side: the focused conversation alone, or back to all"),
    Fullscreen => ("fullscreen", "Transcript", ["M"], "Watching a conversation: the whole screen, or boxed in a window"),
    Tree => ("tree", "Transcript", ["T"], "Watching a conversation: outline of prompts, tool calls and summaries to jump to"),

    Palette => ("palette", "General", [":"], "Command palette"),
    Leader => ("leader", "General", [","], "Leader menu: every command with its key"),
    Help => ("help", "General", ["?"], "Show this help"),
    UsageRange => ("usage-range", "General", ["U"], "Time range of the footer's token and cost total"),
    CycleTheme => ("cycle-theme", "General", ["ctrl-t"], "Next colour theme"),
    Refresh => ("refresh", "General", ["ctrl-r"], "Reload and check agent sessions"),
    Quit => ("quit", "General", ["ctrl-c"], "Quit"),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn names_are_unique_and_round_trip() {
        let mut names = BTreeSet::new();
        for a in Action::ALL {
            assert!(names.insert(a.name()), "duplicate action name {}", a.name());
            assert_eq!(Action::from_name(a.name()), Some(*a));
            assert!(!a.description().is_empty() && !a.group().is_empty());
            assert!(a.name().chars().all(|c| c.is_ascii_lowercase() || c == '-'));
        }
        assert_eq!(Action::from_name("nope"), None);
        assert!(Action::ALL.len() > 40);
    }

    #[test]
    fn groups_are_contiguous() {
        let mut seen: Vec<&str> = Vec::new();
        for a in Action::ALL {
            if seen.last() != Some(&a.group()) {
                assert!(!seen.contains(&a.group()), "group {} is split", a.group());
                seen.push(a.group());
            }
        }
        assert_eq!(seen, vec!["Move", "Views", "Task", "Agents", "Review", "Transcript", "General"]);
    }
}
