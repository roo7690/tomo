//! Pomodoro timer state machine (AGENTS.md §7).
//!
//! Mirrors the reference machine in `design/screens/Main.dc.html`:
//! `focus → short → … → long` after every `rounds` focus sessions, then back
//! to `focus`. Time is passed in explicitly, so the machine is pure and
//! deterministic.

use chrono::{DateTime, Duration, Utc};

use crate::settings::Durations;

/// A timer phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Focus,
    Short,
    Long,
}

impl Phase {
    /// Label shown above the digits.
    pub fn label(self) -> &'static str {
        match self {
            Phase::Focus => "FOCUS",
            Phase::Short => "SHORT BREAK",
            Phase::Long => "LONG BREAK",
        }
    }

    pub fn is_break(self) -> bool {
        self != Phase::Focus
    }
}

/// State used to pick a mascot clip (AGENTS.md §5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MascotState {
    Idle,
    Focus,
    ShortBreak,
    LongBreak,
    Done,
}

/// One cycle-progress dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    Done,
    Current,
    Todo,
}

/// Something that happened while the machine advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimerEvent {
    /// A phase ran to its end. `started` is when it was first started.
    Completed {
        phase: Phase,
        started: DateTime<Utc>,
        ended: DateTime<Utc>,
    },
    /// The machine stopped because the block ended (see
    /// [`TimerMachine::stop_after_phase`]).
    Finished,
}

/// A phase end that will happen if nothing changes (no pause, no meeting).
/// Lets the phone ring on time while the app is not running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseEnd {
    pub at: DateTime<Utc>,
    /// The phase that ends.
    pub ended: Phase,
    /// The phase that starts, and its length.
    pub next: Phase,
    pub next_length: Duration,
    /// The block ended with this phase: the timer stops.
    pub finished: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Run {
    Paused { remaining: Duration },
    Running { ends_at: DateTime<Utc> },
}

/// The timer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerMachine {
    durations: Durations,
    phase: Phase,
    /// Focus sessions completed in the current cycle.
    done: u32,
    run: Run,
    phase_started: Option<DateTime<Utc>>,
    stop_after_phase: bool,
    finished: bool,
    /// Set while a meeting holds the timer; remembers whether it was running.
    held: Option<bool>,
}

impl TimerMachine {
    pub fn new(durations: Durations) -> Self {
        Self {
            durations,
            phase: Phase::Focus,
            done: 0,
            run: Run::Paused {
                remaining: durations.work,
            },
            phase_started: None,
            stop_after_phase: false,
            finished: false,
            held: None,
        }
    }

    pub fn durations(&self) -> Durations {
        self.durations
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Focus sessions completed in the current cycle.
    pub fn done_in_cycle(&self) -> u32 {
        self.done
    }

    pub fn is_running(&self) -> bool {
        matches!(self.run, Run::Running { .. })
    }

    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// When the running phase ends, if running.
    pub fn ends_at(&self) -> Option<DateTime<Utc>> {
        match self.run {
            Run::Running { ends_at } => Some(ends_at),
            Run::Paused { .. } => None,
        }
    }

    pub fn length_of(&self, phase: Phase) -> Duration {
        match phase {
            Phase::Focus => self.durations.work,
            Phase::Short => self.durations.short,
            Phase::Long => self.durations.long,
        }
    }

    /// Time left in the current phase, never negative.
    pub fn remaining(&self, now: DateTime<Utc>) -> Duration {
        match self.run {
            Run::Paused { remaining } => remaining,
            Run::Running { ends_at } => (ends_at - now).max(Duration::zero()),
        }
    }

    /// `MM:SS`, rounded up to the next whole second like a countdown.
    pub fn display(&self, now: DateTime<Utc>) -> String {
        let ms = self.remaining(now).num_milliseconds();
        let secs = (ms + 999) / 1000;
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }

    pub fn dots(&self) -> Vec<Dot> {
        (0..self.durations.rounds)
            .map(|i| {
                if i < self.done {
                    Dot::Done
                } else if i == self.done && self.phase == Phase::Focus {
                    Dot::Current
                } else {
                    Dot::Todo
                }
            })
            .collect()
    }

    pub fn mascot(&self) -> MascotState {
        if self.finished {
            return MascotState::Done;
        }
        match self.phase {
            Phase::Focus if self.is_running() => MascotState::Focus,
            Phase::Focus => MascotState::Idle,
            Phase::Short => MascotState::ShortBreak,
            Phase::Long => MascotState::LongBreak,
        }
    }

    pub fn start(&mut self, now: DateTime<Utc>) {
        if let Run::Paused { remaining } = self.run {
            // Starting during a meeting overrides the hold: the user chose
            // to focus through it.
            self.held = None;
            self.finished = false;
            self.phase_started.get_or_insert(now);
            self.run = Run::Running {
                ends_at: now + remaining,
            };
        }
    }

    pub fn pause(&mut self, now: DateTime<Utc>) {
        if let Some(h) = self.held.as_mut() {
            *h = false;
        }
        if let Run::Running { ends_at } = self.run {
            self.run = Run::Paused {
                remaining: (ends_at - now).max(Duration::zero()),
            };
        }
    }

    pub fn toggle(&mut self, now: DateTime<Utc>) {
        // A held timer shows play: pressing it focuses through the meeting.
        if self.is_running() {
            self.pause(now);
        } else {
            self.start(now);
        }
    }

    /// Stops and restarts the current phase from its full length.
    pub fn reset(&mut self) {
        self.run = Run::Paused {
            remaining: self.length_of(self.phase),
        };
        self.phase_started = None;
    }

    /// Moves to the next phase. A running timer keeps running.
    pub fn skip(&mut self, now: DateTime<Utc>) {
        let running = self.is_running();
        self.advance();
        if running {
            self.start(now);
        }
    }

    /// Adds time to the current phase (the "+5 min" button on a break).
    pub fn extend(&mut self, by: Duration) {
        match &mut self.run {
            Run::Paused { remaining } => *remaining += by,
            Run::Running { ends_at } => *ends_at += by,
        }
    }

    /// Stop once the current phase ends (the block has ended, §7).
    pub fn stop_after_phase(&mut self, on: bool) {
        self.stop_after_phase = on;
    }

    /// Applies new durations. A phase that has not been started picks up the
    /// new length; a started phase keeps its remaining time.
    pub fn set_durations(&mut self, durations: Durations) {
        self.durations = durations;
        if self.done >= durations.rounds {
            self.done = 0;
        }
        if self.phase_started.is_none() && !self.is_running() {
            self.run = Run::Paused {
                remaining: self.length_of(self.phase),
            };
        }
    }

    /// Starts a fresh cycle with new durations, stopped.
    pub fn restart_cycle(&mut self, durations: Durations) {
        *self = Self::new(durations);
    }

    /// Holds the timer for a meeting (§7). It resumes on [`Self::release`]
    /// if it was running.
    pub fn hold(&mut self, now: DateTime<Utc>) {
        if self.held.is_none() {
            let was_running = self.is_running();
            self.pause(now);
            self.held = Some(was_running);
        }
    }

    pub fn release(&mut self, now: DateTime<Utc>) {
        if let Some(was_running) = self.held.take()
            && was_running
        {
            self.start(now);
        }
    }

    /// Advances the clock. Every phase that ended at or before `now` is
    /// completed; the next phase starts at the exact end of the previous one,
    /// so time spent suspended is accounted for.
    /// The next `limit` phase ends while running; empty when paused.
    pub fn upcoming(&self, limit: usize) -> Vec<PhaseEnd> {
        let mut m = self.clone();
        let mut out = Vec::new();
        while out.len() < limit {
            let Some(at) = m.ends_at() else { break };
            let ended = m.phase;
            let events = m.tick(at);
            let finished = events.contains(&TimerEvent::Finished);
            out.push(PhaseEnd {
                at,
                ended,
                next: m.phase,
                next_length: m.length_of(m.phase),
                finished,
            });
            if finished {
                break;
            }
        }
        out
    }

    pub fn tick(&mut self, now: DateTime<Utc>) -> Vec<TimerEvent> {
        let mut events = Vec::new();
        while let Run::Running { ends_at } = self.run {
            if now < ends_at {
                break;
            }
            events.push(TimerEvent::Completed {
                phase: self.phase,
                started: self
                    .phase_started
                    .unwrap_or(ends_at - self.length_of(self.phase)),
                ended: ends_at,
            });
            self.advance();
            if self.stop_after_phase {
                self.stop_after_phase = false;
                self.finished = true;
                events.push(TimerEvent::Finished);
                break;
            }
            self.phase_started = Some(ends_at);
            self.run = Run::Running {
                ends_at: ends_at + self.length_of(self.phase),
            };
        }
        events
    }

    fn advance(&mut self) {
        let rounds = self.durations.rounds.max(1);
        if self.phase == Phase::Focus {
            self.done += 1;
            self.phase = if self.done.is_multiple_of(rounds) {
                Phase::Long
            } else {
                Phase::Short
            };
        } else {
            self.done %= rounds;
            self.phase = Phase::Focus;
        }
        self.phase_started = None;
        self.run = Run::Paused {
            remaining: self.length_of(self.phase),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }

    fn mins(m: i64) -> Duration {
        Duration::minutes(m)
    }

    fn machine() -> TimerMachine {
        TimerMachine::new(Durations::default())
    }

    #[test]
    fn initial_state() {
        let m = machine();
        assert_eq!(m.phase(), Phase::Focus);
        assert_eq!(m.display(t0()), "25:00");
        assert_eq!(
            m.dots(),
            vec![Dot::Current, Dot::Todo, Dot::Todo, Dot::Todo]
        );
        assert_eq!(m.mascot(), MascotState::Idle);
    }

    #[test]
    fn counts_down_and_pauses() {
        let mut m = machine();
        m.start(t0());
        assert_eq!(m.mascot(), MascotState::Focus);
        assert_eq!(m.display(t0() + Duration::seconds(61)), "23:59");
        m.pause(t0() + mins(10));
        assert_eq!(m.remaining(t0() + mins(30)), mins(15));
        m.toggle(t0() + mins(30));
        assert_eq!(m.ends_at(), Some(t0() + mins(45)));
    }

    #[test]
    fn full_cycle_matches_reference() {
        let mut m = machine();
        let mut now = t0();
        m.start(now);
        let mut phases = Vec::new();
        for _ in 0..8 {
            now = m.ends_at().unwrap();
            let ev = m.tick(now);
            assert_eq!(ev.len(), 1);
            phases.push(m.phase());
        }
        use Phase::*;
        assert_eq!(
            phases,
            vec![Short, Focus, Short, Focus, Short, Focus, Long, Focus]
        );
        assert_eq!(m.done_in_cycle(), 0);
        assert!(m.is_running());
    }

    #[test]
    fn dots_during_break() {
        let mut m = machine();
        m.skip(t0());
        assert_eq!(m.phase(), Phase::Short);
        assert_eq!(m.dots(), vec![Dot::Done, Dot::Todo, Dot::Todo, Dot::Todo]);
        m.skip(t0());
        assert_eq!(
            m.dots(),
            vec![Dot::Done, Dot::Current, Dot::Todo, Dot::Todo]
        );
    }

    #[test]
    fn completed_event_spans_the_session() {
        let mut m = machine();
        m.start(t0());
        m.pause(t0() + mins(5));
        m.start(t0() + mins(7));
        let ev = m.tick(t0() + mins(40));
        assert_eq!(
            ev[0],
            TimerEvent::Completed {
                phase: Phase::Focus,
                started: t0(),
                ended: t0() + mins(27),
            }
        );
        // The short break started at 27 and ended at 32; focus is running.
        assert_eq!(ev.len(), 2);
        assert_eq!(m.phase(), Phase::Focus);
        assert_eq!(m.remaining(t0() + mins(40)), mins(17));
    }

    #[test]
    fn reset_restarts_phase_and_stops() {
        let mut m = machine();
        m.start(t0());
        m.reset();
        assert!(!m.is_running());
        assert_eq!(m.remaining(t0() + mins(3)), mins(25));
    }

    #[test]
    fn skip_keeps_running() {
        let mut m = machine();
        m.start(t0());
        m.skip(t0() + mins(1));
        assert!(m.is_running());
        assert_eq!(m.ends_at(), Some(t0() + mins(6)));
        assert!(m.tick(t0() + mins(2)).is_empty());
    }

    #[test]
    fn stop_after_phase() {
        let mut m = machine();
        m.start(t0());
        m.stop_after_phase(true);
        let ev = m.tick(t0() + mins(60));
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[1], TimerEvent::Finished);
        assert!(!m.is_running());
        assert_eq!(m.mascot(), MascotState::Done);
        assert_eq!(m.phase(), Phase::Short);
        m.start(t0() + mins(61));
        assert_eq!(m.mascot(), MascotState::ShortBreak);
    }

    #[test]
    fn upcoming_phase_ends() {
        let mut m = machine();
        assert!(m.upcoming(5).is_empty());
        m.start(t0());
        let ends = m.upcoming(9);
        assert_eq!(ends.len(), 9);
        // 25 focus, 5 short ×3, then 15 long after the fourth focus.
        assert_eq!(ends[0].at, t0() + mins(25));
        assert_eq!((ends[0].ended, ends[0].next), (Phase::Focus, Phase::Short));
        assert_eq!(ends[0].next_length, mins(5));
        assert_eq!(ends[1].at, t0() + mins(30));
        assert_eq!((ends[1].ended, ends[1].next), (Phase::Short, Phase::Focus));
        assert_eq!((ends[6].ended, ends[6].next), (Phase::Focus, Phase::Long));
        assert_eq!(ends[6].next_length, mins(15));
        assert_eq!(ends[7].at, ends[6].at + mins(15));
        // The machine itself does not move.
        assert_eq!(m.phase(), Phase::Focus);
        assert_eq!(m.ends_at(), Some(t0() + mins(25)));
        // Block ending: the list stops at the last phase.
        m.stop_after_phase(true);
        let ends = m.upcoming(9);
        assert_eq!(ends.len(), 1);
        assert!(ends[0].finished);
    }

    #[test]
    fn hold_and_release() {
        let mut m = machine();
        m.start(t0());
        m.hold(t0() + mins(5));
        assert!(!m.is_running());
        m.release(t0() + mins(35));
        assert!(m.is_running());
        assert_eq!(m.ends_at(), Some(t0() + mins(55)));
    }

    #[test]
    fn toggle_during_a_meeting_starts() {
        let mut m = machine();
        m.start(t0());
        m.hold(t0() + mins(5));
        m.toggle(t0() + mins(6));
        assert!(m.is_running());
        assert_eq!(m.ends_at(), Some(t0() + mins(26)));
    }

    #[test]
    fn start_during_a_meeting_overrides_the_hold() {
        let mut m = machine();
        m.hold(t0());
        m.start(t0() + mins(1));
        assert!(m.is_running());
        assert!(!m.is_held());
        assert_eq!(m.ends_at(), Some(t0() + mins(26)));
    }

    #[test]
    fn hold_when_paused_stays_paused() {
        let mut m = machine();
        m.hold(t0());
        m.release(t0() + mins(1));
        assert!(!m.is_running());
    }

    #[test]
    fn extend_break() {
        let mut m = machine();
        m.skip(t0());
        m.extend(mins(5));
        assert_eq!(m.display(t0()), "10:00");
    }

    #[test]
    fn custom_durations() {
        let d = Durations {
            work: mins(50),
            short: mins(10),
            long: mins(20),
            rounds: 2,
        };
        let mut m = TimerMachine::new(d);
        m.skip(t0());
        m.skip(t0());
        m.skip(t0());
        assert_eq!(m.phase(), Phase::Long);
        assert_eq!(m.display(t0()), "20:00");
    }

    #[test]
    fn set_durations_applies_to_unstarted_phase() {
        let mut m = machine();
        let d = Durations {
            work: mins(50),
            ..Durations::default()
        };
        m.set_durations(d);
        assert_eq!(m.display(t0()), "50:00");
        m.start(t0());
        m.set_durations(Durations::default());
        assert_eq!(m.remaining(t0()), mins(50));
    }
}
