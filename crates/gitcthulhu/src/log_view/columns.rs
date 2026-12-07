//! The columns of the log (Graph, Message, Author, Date, Sha): which are shown and how wide they are.
//!
//! Pure layout arithmetic in dp. One shown column is flexible and takes what the others leave: Message, or the
//! last shown column while Message is hidden. Until the user drags a boundary the other columns have their default
//! widths; after that they are shares of the log pane's width, so they keep their proportions when the pane is
//! resized.

use serde::{Deserialize, Serialize};

use crate::metrics::log as m;

/// A column of the log, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogColumn {
    Graph,
    Message,
    Author,
    Date,
    Sha,
}

impl LogColumn {
    /// Every column, in display order.
    pub const ALL: [LogColumn; 5] = [
        LogColumn::Graph,
        LogColumn::Message,
        LogColumn::Author,
        LogColumn::Date,
        LogColumn::Sha,
    ];

    /// The header and menu label.
    pub fn label(self) -> &'static str {
        match self {
            LogColumn::Graph => "Graph",
            LogColumn::Message => "Message",
            LogColumn::Author => "Author",
            LogColumn::Date => "Date",
            LogColumn::Sha => "Sha",
        }
    }

    /// The lower-case name used in element ids and QA scenarios.
    pub fn key(self) -> &'static str {
        match self {
            LogColumn::Graph => "graph",
            LogColumn::Message => "message",
            LogColumn::Author => "author",
            LogColumn::Date => "date",
            LogColumn::Sha => "sha",
        }
    }

    /// The narrowest the column gets while the pane has room for every minimum.
    pub fn min_width(self) -> f32 {
        match self {
            LogColumn::Graph => m::GRAPH_MIN_W,
            LogColumn::Message => m::MESSAGE_MIN_W,
            LogColumn::Author | LogColumn::Date | LogColumn::Sha => m::COLUMN_MIN_W,
        }
    }

    /// The width without a stored share; `graph_auto` is the graph width fitted to the lanes.
    fn default_width(self, graph_auto: f32) -> f32 {
        match self {
            LogColumn::Graph => graph_auto,
            LogColumn::Message => m::MESSAGE_MIN_W,
            LogColumn::Author => m::AUTHOR_DEFAULT_W,
            LogColumn::Date => m::DATE_DEFAULT_W,
            LogColumn::Sha => m::SHA_DEFAULT_W,
        }
    }
}

/// Widths of the columns as shares of the log pane's width. Message has none: it takes the rest. A share that is not
/// positive means "the default width".
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnShares {
    pub graph: f32,
    pub author: f32,
    pub date: f32,
    pub sha: f32,
}

impl ColumnShares {
    fn get(&self, column: LogColumn) -> f32 {
        match column {
            LogColumn::Graph => self.graph,
            LogColumn::Message => 0.,
            LogColumn::Author => self.author,
            LogColumn::Date => self.date,
            LogColumn::Sha => self.sha,
        }
    }

    fn values_mut(&mut self) -> [&mut f32; 4] {
        [
            &mut self.graph,
            &mut self.author,
            &mut self.date,
            &mut self.sha,
        ]
    }
}

/// The log columns of one repository: which are shown and how wide they are (`repos.json`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogColumns {
    pub graph: bool,
    pub message: bool,
    pub author: bool,
    pub date: bool,
    pub sha: bool,
    /// `None` until a boundary is dragged: default widths, the graph fitted to its lanes.
    pub shares: Option<ColumnShares>,
}

impl Default for LogColumns {
    /// Graph, Message and Date with their default widths.
    fn default() -> Self {
        Self {
            graph: true,
            message: true,
            author: false,
            date: true,
            sha: false,
            shares: None,
        }
    }
}

impl LogColumns {
    /// Whether `column` is shown.
    pub fn shows(&self, column: LogColumn) -> bool {
        match column {
            LogColumn::Graph => self.graph,
            LogColumn::Message => self.message,
            LogColumn::Author => self.author,
            LogColumn::Date => self.date,
            LogColumn::Sha => self.sha,
        }
    }

    /// The shown columns, in display order.
    pub fn shown(&self) -> impl Iterator<Item = LogColumn> + '_ {
        LogColumn::ALL.into_iter().filter(|c| self.shows(*c))
    }

    /// The same columns with `column` shown or hidden. The last shown column stays shown.
    pub fn with_shown(mut self, column: LogColumn, shown: bool) -> Self {
        let slot = match column {
            LogColumn::Graph => &mut self.graph,
            LogColumn::Message => &mut self.message,
            LogColumn::Author => &mut self.author,
            LogColumn::Date => &mut self.date,
            LogColumn::Sha => &mut self.sha,
        };
        let before = std::mem::replace(slot, shown);
        if self.shown().next().is_none() {
            return self.with_shown(column, before);
        }
        self
    }

    /// The column that takes the width the others leave: Message, or the last shown one while Message is hidden.
    pub fn flexible(&self) -> Option<LogColumn> {
        if self.message {
            Some(LogColumn::Message)
        } else {
            self.shown().last()
        }
    }

    /// The shown column after `column`.
    pub fn next_shown(&self, column: LogColumn) -> Option<LogColumn> {
        self.shown().skip_while(|c| *c != column).nth(1)
    }

    /// The columns as loaded from a file made usable: at least one column is shown, and every share is a number in
    /// `0..=1` (0 = default width). Shares that say nothing are dropped, so untouched columns equal the default.
    pub fn sanitized(mut self) -> Self {
        if self.shown().next().is_none() {
            return Self::default();
        }
        if let Some(shares) = &mut self.shares {
            for share in shares.values_mut() {
                *share = if share.is_finite() && *share > 0. {
                    share.min(1.)
                } else {
                    0.
                };
            }
            if *shares == ColumnShares::default() {
                self.shares = None;
            }
        }
        self
    }
}

/// The widths of the columns in dp, 0 for hidden ones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ColumnWidths([f32; 5]);

impl ColumnWidths {
    /// The width of `column`.
    pub fn get(&self, column: LogColumn) -> f32 {
        self.0[column as usize]
    }

    fn set(&mut self, column: LogColumn, width: f32) {
        self.0[column as usize] = width;
    }
}

/// The widths of `columns` in a log pane `pane` dp wide (`None` before the pane was laid out: the flexible column
/// then gets its minimum). `graph_auto` is the default graph width (fitted to the lanes).
///
/// A column other than the flexible one is `pane × share` rounded to whole dp, or its default width without a
/// share, and at least its minimum. The flexible column takes the rest, so the widths add up to `pane`. When that
/// would leave the flexible column less than its minimum, the others give up what they have above their minimums,
/// in proportion. In a pane too narrow for every minimum, all shown columns share it in proportion to their
/// minimums: none of them disappears while the pane has any width.
pub fn resolve(columns: &LogColumns, pane: Option<f32>, graph_auto: f32) -> ColumnWidths {
    let mut widths = ColumnWidths::default();
    let Some(flexible) = columns.flexible() else {
        return widths;
    };
    let fixed = || columns.shown().filter(move |c| *c != flexible);
    for column in fixed() {
        let share = columns
            .shares
            .map(|s| s.get(column))
            .filter(|share| *share > 0.);
        let width = match (share, pane) {
            (Some(share), Some(pane)) => (pane * share).round(),
            _ => column.default_width(graph_auto),
        };
        widths.set(column, width.max(column.min_width()));
    }
    let Some(pane) = pane else {
        widths.set(flexible, flexible.min_width());
        return widths;
    };
    let taken: f32 = fixed().map(|c| widths.get(c)).sum();
    let room = pane - flexible.min_width();
    if taken > room {
        let least: f32 = fixed().map(LogColumn::min_width).sum();
        for column in fixed() {
            let min = column.min_width();
            let width = if least < room {
                min + (widths.get(column) - min) * (room - least) / (taken - least)
            } else {
                min * pane / (least + flexible.min_width())
            };
            widths.set(column, width.floor());
        }
    }
    let taken: f32 = fixed().map(|c| widths.get(c)).sum();
    widths.set(flexible, pane - taken);
    widths
}

/// `columns` after the boundary between `left` and the next shown column moved `moved` dp to the right, starting
/// from the widths `start` in a pane `pane` dp wide. Width moves between those two columns only, and neither gets
/// narrower than its minimum. Every shown column's share is stored, so all of them scale with the pane from here on.
///
/// Nothing changes in a pane too narrow for every minimum: the widths there are the minimums' shares of the pane
/// whatever the stored shares say, so a drag would store a resize that shows only once the pane is wider.
pub fn dragged(
    columns: &LogColumns,
    start: &ColumnWidths,
    left: LogColumn,
    moved: f32,
    pane: f32,
) -> LogColumns {
    let Some(right) = columns.next_shown(left) else {
        return *columns;
    };
    let minimums: f32 = columns.shown().map(LogColumn::min_width).sum();
    if pane <= minimums {
        return *columns;
    }
    let both = start.get(left) + start.get(right);
    let least = left.min_width().min(both);
    let most = (both - right.min_width()).max(least);
    let left_width = (start.get(left) + moved).clamp(least, most);
    let mut widths = *start;
    widths.set(left, left_width);
    widths.set(right, both - left_width);
    let before = columns.shares.unwrap_or_default();
    let share = |column: LogColumn| {
        if columns.shows(column) {
            widths.get(column) / pane
        } else {
            before.get(column)
        }
    };
    LogColumns {
        shares: Some(ColumnShares {
            graph: share(LogColumn::Graph),
            author: share(LogColumn::Author),
            date: share(LogColumn::Date),
            sha: share(LogColumn::Sha),
        }),
        ..*columns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_SHOWN: LogColumns = LogColumns {
        graph: true,
        message: true,
        author: true,
        date: true,
        sha: true,
        shares: None,
    };

    fn widths(columns: &LogColumns, pane: f32) -> [f32; 5] {
        let w = resolve(columns, Some(pane), 120.);
        LogColumn::ALL.map(|c| w.get(c))
    }

    #[test]
    fn default_columns_have_default_widths_and_message_takes_the_rest() {
        assert_eq!(
            widths(&LogColumns::default(), 714.),
            [120., 444., 0., 150., 0.],
            "Graph and Date are fixed, Message gets 714 - 120 - 150"
        );
        assert_eq!(
            widths(&ALL_SHOWN, 1000.),
            [120., 490., 140., 150., 100.],
            "every fixed column has its default width"
        );
    }

    #[test]
    fn the_last_shown_column_is_flexible_while_message_is_hidden() {
        let columns = ALL_SHOWN.with_shown(LogColumn::Message, false);
        assert_eq!(columns.flexible(), Some(LogColumn::Sha), "Sha is last");
        assert_eq!(
            widths(&columns, 1000.),
            [120., 0., 140., 150., 590.],
            "Sha takes what Graph, Author and Date leave"
        );
        let graph_only = LogColumns {
            message: false,
            date: false,
            ..LogColumns::default()
        };
        assert_eq!(
            widths(&graph_only, 500.),
            [500., 0., 0., 0., 0.],
            "a single column fills the pane"
        );
    }

    #[test]
    fn shares_keep_their_proportions_when_the_pane_is_resized() {
        let start = resolve(&ALL_SHOWN, Some(1000.), 120.);
        let columns = dragged(&ALL_SHOWN, &start, LogColumn::Graph, 80., 1000.);
        assert_eq!(
            widths(&columns, 1000.),
            [200., 410., 140., 150., 100.],
            "the drag took 80 dp from Message"
        );
        assert_eq!(
            widths(&columns, 2000.),
            [400., 820., 280., 300., 200.],
            "twice the pane, twice every column"
        );
        for pane in [640., 777., 1234.5] {
            let total: f32 = widths(&columns, pane).iter().sum();
            assert_eq!(total, pane, "the columns fill the pane exactly");
        }
    }

    #[test]
    fn a_drag_moves_width_between_two_neighbours_and_stops_at_their_minimums() {
        let start = resolve(&ALL_SHOWN, Some(1000.), 120.);
        let author_date = |moved| {
            widths(
                &dragged(&ALL_SHOWN, &start, LogColumn::Author, moved, 1000.),
                1000.,
            )
        };
        assert_eq!(
            author_date(30.),
            [120., 490., 170., 120., 100.],
            "30 dp go from Date to Author, nothing else moves"
        );
        assert_eq!(
            author_date(500.),
            [120., 490., 230., 60., 100.],
            "Date stops at its minimum"
        );
        assert_eq!(
            author_date(-500.),
            [120., 490., 60., 230., 100.],
            "Author stops at its minimum"
        );
        let message_author = dragged(&ALL_SHOWN, &start, LogColumn::Message, -100., 1000.);
        assert_eq!(
            widths(&message_author, 1000.),
            [120., 390., 240., 150., 100.],
            "dragging the flexible column's right edge resizes its neighbour"
        );
        let last = dragged(&ALL_SHOWN, &start, LogColumn::Sha, 50., 1000.);
        assert_eq!(
            last, ALL_SHOWN,
            "there is no boundary after the last column"
        );
    }

    #[test]
    fn minimums_hold_until_the_pane_is_too_narrow_for_them() {
        let start = resolve(&ALL_SHOWN, Some(1000.), 120.);
        let columns = dragged(&ALL_SHOWN, &start, LogColumn::Graph, 0., 1000.);
        assert_eq!(
            widths(&columns, 600.),
            [100., 266., 84., 90., 60.],
            "Graph and Sha are pinned at their minimums, the others keep their shares"
        );
        // Not enough room for the widths, enough for the minimums: nothing goes below its minimum.
        let tight = widths(&ALL_SHOWN, 500.);
        for (column, width) in LogColumn::ALL.into_iter().zip(tight) {
            assert!(
                width >= column.min_width(),
                "{column:?} keeps its minimum: {tight:?}"
            );
        }
        assert_eq!(tight.iter().sum::<f32>(), 500., "and the pane is filled");
        // Not even the minimums (100 + 100 + 60 + 60 + 60) fit: every column gets its minimum's share of the pane.
        assert_eq!(
            widths(&columns, 300.),
            [78., 81., 47., 47., 47.],
            "300 / 380 of each minimum, Message takes the rounding"
        );
        let sliver = widths(&columns, 90.);
        assert!(
            sliver.iter().all(|w| *w > 0.),
            "no shown column disappears, even in a pane narrower than Message's minimum: {sliver:?}"
        );
        assert_eq!(
            sliver.iter().sum::<f32>(),
            90.,
            "and the pane is still filled"
        );
        assert_eq!(
            widths(&columns, 0.),
            [0.; 5],
            "an empty pane has empty columns"
        );
    }

    #[test]
    fn a_drag_in_a_pane_too_narrow_for_the_minimums_changes_nothing() {
        let wide = resolve(&ALL_SHOWN, Some(1000.), 120.);
        let columns = dragged(&ALL_SHOWN, &wide, LogColumn::Graph, 0., 1000.);
        // 300 dp cannot hold 380 dp of minimums: the widths there do not follow the shares, and a drag has
        // nothing to show for itself.
        let start = resolve(&columns, Some(300.), 120.);
        for moved in [-10., 10.] {
            assert_eq!(
                dragged(&columns, &start, LogColumn::Graph, moved, 300.),
                columns,
                "a drag by {moved} dp stores nothing"
            );
        }
        // With room for the minimums the drag works again.
        let start = resolve(&columns, Some(400.), 120.);
        let after = dragged(&columns, &start, LogColumn::Graph, 10., 400.);
        assert_eq!(
            widths(&after, 400.),
            [110., 110., 60., 60., 60.],
            "10 dp go from Message to Graph"
        );
    }

    #[test]
    fn the_pane_is_unknown_on_the_first_frame() {
        let w = resolve(&LogColumns::default(), None, 120.);
        assert_eq!(
            LogColumn::ALL.map(|c| w.get(c)),
            [120., 100., 0., 150., 0.],
            "default widths; the flexible column is laid out by the flex box"
        );
    }

    #[test]
    fn hiding_and_showing_columns() {
        let columns = LogColumns::default().with_shown(LogColumn::Sha, true);
        assert!(columns.sha, "Sha is shown");
        assert_eq!(
            columns.next_shown(LogColumn::Message),
            Some(LogColumn::Date),
            "Author is hidden, so Date follows Message"
        );
        let only_message = LogColumns::default()
            .with_shown(LogColumn::Graph, false)
            .with_shown(LogColumn::Date, false);
        assert_eq!(
            only_message.with_shown(LogColumn::Message, false),
            only_message,
            "the last shown column cannot be hidden"
        );
    }

    #[test]
    fn a_hidden_column_keeps_its_share_for_when_it_is_shown_again() {
        let start = resolve(&ALL_SHOWN, Some(1000.), 120.);
        let columns = dragged(&ALL_SHOWN, &start, LogColumn::Author, 60., 1000.);
        let hidden = columns.with_shown(LogColumn::Author, false);
        let start = resolve(&hidden, Some(1000.), 120.);
        let moved = dragged(&hidden, &start, LogColumn::Graph, 10., 1000.);
        assert_eq!(
            widths(&moved.with_shown(LogColumn::Author, true), 1000.),
            [130., 480., 200., 90., 100.],
            "Author comes back 200 dp wide"
        );
    }

    #[test]
    fn sanitized_repairs_what_a_file_may_contain() {
        let nothing = LogColumns {
            graph: false,
            message: false,
            date: false,
            ..LogColumns::default()
        };
        assert_eq!(
            nothing.sanitized(),
            LogColumns::default(),
            "no column shown: the defaults"
        );
        let broken = LogColumns {
            shares: Some(ColumnShares {
                graph: f32::NAN,
                author: -1.,
                date: 7.,
                sha: 0.25,
            }),
            ..LogColumns::default()
        };
        assert_eq!(
            broken.sanitized().shares,
            Some(ColumnShares {
                graph: 0.,
                author: 0.,
                date: 1.,
                sha: 0.25,
            }),
            "bad shares mean the default width, a share is at most the whole pane"
        );
        let empty = LogColumns {
            shares: Some(ColumnShares {
                graph: f32::INFINITY,
                ..ColumnShares::default()
            }),
            ..LogColumns::default()
        };
        assert_eq!(
            empty.sanitized(),
            LogColumns::default(),
            "shares that say nothing are dropped"
        );
    }

    #[test]
    fn columns_round_trip_through_json_and_tolerate_other_versions() {
        let start = resolve(&ALL_SHOWN, Some(1000.), 120.);
        let columns = dragged(&ALL_SHOWN, &start, LogColumn::Graph, 80., 1000.);
        let json = serde_json::to_string(&columns).expect("plain data serializes");
        let back: LogColumns = serde_json::from_str(&json).expect("what was written reads back");
        assert_eq!(back, columns, "a round trip changes nothing");
        let other: LogColumns = serde_json::from_str(
            r#"{"sha":true,"branch":true,"shares":{"graph":0.2,"branch":0.1}}"#,
        )
        .expect("unknown keys are ignored, missing ones get their defaults");
        assert_eq!(
            other,
            LogColumns {
                sha: true,
                shares: Some(ColumnShares {
                    graph: 0.2,
                    ..ColumnShares::default()
                }),
                ..LogColumns::default()
            },
            "only the known keys count"
        );
    }
}
