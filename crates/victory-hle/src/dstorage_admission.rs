//! Staging admission across DirectStorage queues. Only each queue's head
//! can enter. A blocked head gets the next staging space that fits it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) lane: u64,
    pub(crate) sequence: u64,
    pub(crate) staging: u64,
    /// Class virtual time, class, and lane virtual time.
    pub(crate) rank: (u64, usize, u64),
}

impl Head {
    fn order(self) -> ((u64, usize, u64), u64, u64) {
        (self.rank, self.sequence, self.lane)
    }
}

const MAX_BACKFILLS: u8 = 4;

#[derive(Clone, Copy)]
struct Reservation {
    lane: u64,
    sequence: u64,
    admitted: u8,
}

#[derive(Default)]
pub(crate) struct Admission {
    reserved: Option<Reservation>,
}

impl Admission {
    /// Returns the chosen head and whether it passed a blocked queue. Bound
    /// the number of passes so enough staging eventually drains even if
    /// smaller reads keep arriving.
    pub(crate) fn choose(
        &mut self,
        heads: impl IntoIterator<Item = Head>,
        staged: u64,
        capacity: u64,
    ) -> Option<(Head, bool)> {
        let fits = |h: Head| staged == 0 || h.staging <= capacity.saturating_sub(staged);
        let mut first: Option<Head> = None;
        let mut ready: Option<Head> = None;
        let mut reserved = None;
        for head in heads {
            if first.is_none_or(|first| head.order() < first.order()) {
                first = Some(head);
            }
            if fits(head) && ready.is_none_or(|ready| head.order() < ready.order()) {
                ready = Some(head);
            }
            if self
                .reserved
                .is_some_and(|r| (r.lane, r.sequence) == (head.lane, head.sequence))
            {
                reserved = Some(head);
            }
        }
        if reserved.is_none() {
            self.reserved = None;
        }
        let next = reserved.or(first)?;
        if fits(next) {
            self.reserved = None;
            return Some((next, false));
        }
        let reservation = self.reserved.get_or_insert(Reservation {
            lane: next.lane,
            sequence: next.sequence,
            admitted: 0,
        });
        if reservation.admitted == MAX_BACKFILLS {
            return None;
        }
        let ready = ready?;
        reservation.admitted += 1;
        Some((ready, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(lane: u64, sequence: u64, staging: u64) -> Head {
        Head {
            lane,
            sequence,
            staging,
            rank: (0, 0, 0),
        }
    }

    #[test]
    fn uses_idle_staging_for_other_lanes_without_delaying_the_reserved_head_once_it_fits() {
        let mut admission = Admission::default();
        let large = head(0, 2, 75);
        let medium = head(1, 6, 25);
        let raw = head(2, 1, 0);
        assert_eq!(
            admission.choose([large, medium], 65, 100),
            Some((medium, true))
        );
        assert_eq!(admission.choose([large, raw], 90, 100), Some((raw, true)));
        assert_eq!(
            admission.choose([large, raw], 25, 100),
            Some((large, false))
        );
    }

    #[test]
    fn limits_bypasses_and_allows_an_oversized_head_after_staging_has_drained() {
        let mut admission = Admission::default();
        let large = head(0, 8, 120);
        let raw = head(1, 9, 0);
        for i in 0..MAX_BACKFILLS {
            let raw = head(1, 9 + u64::from(i), 0);
            assert_eq!(admission.choose([large, raw], 50, 100), Some((raw, true)));
        }
        assert_eq!(admission.choose([large, raw], 25, 100), None);
        assert_eq!(admission.choose([large, raw], 0, 100), Some((large, false)));
        assert_eq!(admission.choose([raw], 120, 100), Some((raw, false)));
    }

    #[test]
    fn a_lane_removal_or_a_new_head_drops_the_old_reservation() {
        let mut admission = Admission::default();
        let blocked = head(0, 1, 85);
        let next = head(0, 14, 20);
        let other = head(1, 4, 25);
        assert_eq!(admission.choose([blocked], 50, 100), None);
        assert_eq!(
            admission.choose([next, other], 50, 100),
            Some((other, false))
        );
        assert_eq!(admission.choose([blocked], 50, 100), None);
        assert_eq!(admission.choose([other], 50, 100), Some((other, false)));
    }

    #[test]
    fn compares_class_before_lane_clock_and_then_submission_order() {
        let mut admission = Admission::default();
        let mut a = head(0, 1, 1);
        let mut b = head(1, 2, 1);
        a.rank = (3, 0, 0);
        b.rank = (2, 2, 4);
        assert_eq!(admission.choose([a, b], 0, 100), Some((b, false)));
        a.rank = (2, 1, 8);
        assert_eq!(admission.choose([a, b], 0, 100), Some((a, false)));
        a.rank = (2, 2, 4);
        assert_eq!(admission.choose([a, b], 0, 100), Some((a, false)));
    }
}
