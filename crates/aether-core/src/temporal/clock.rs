use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ReplicaId(pub u32);

/// Hybrid logical clock stamp. Field order defines the total order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Hlc {
    pub wall_ms: u64,
    pub counter: u32,
    pub replica: ReplicaId,
}

impl Hlc {
    /// Greatest possible stamp at or before `wall_ms`; used as a scrub upper bound.
    pub const fn upper_bound(wall_ms: u64) -> Self {
        Self {
            wall_ms,
            counter: u32::MAX,
            replica: ReplicaId(u32::MAX),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HlcClock {
    replica: ReplicaId,
    last: Hlc,
}

impl HlcClock {
    pub fn new(replica: ReplicaId) -> Self {
        Self {
            replica,
            last: Hlc {
                wall_ms: 0,
                counter: 0,
                replica,
            },
        }
    }

    /// Stamp a local event. `wall_ms` is injected so tests stay deterministic.
    pub fn tick(&mut self, wall_ms: u64) -> Hlc {
        self.last = if wall_ms > self.last.wall_ms {
            Hlc {
                wall_ms,
                counter: 0,
                replica: self.replica,
            }
        } else {
            Hlc {
                wall_ms: self.last.wall_ms,
                counter: self.last.counter.saturating_add(1),
                replica: self.replica,
            }
        };
        self.last
    }

    /// Fold a remote stamp in so later local stamps order after it.
    pub fn observe(&mut self, remote: Hlc) {
        if remote > self.last {
            self.last = Hlc {
                replica: self.replica,
                ..remote
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_even_if_wall_clock_regresses() {
        let mut c = HlcClock::new(ReplicaId(1));
        let a = c.tick(100);
        let b = c.tick(50);
        let d = c.tick(50);
        assert!(a < b && b < d);
    }

    #[test]
    fn observe_orders_after_remote() {
        let mut c = HlcClock::new(ReplicaId(1));
        let remote = Hlc {
            wall_ms: 500,
            counter: 3,
            replica: ReplicaId(2),
        };
        c.observe(remote);
        assert!(c.tick(10) > remote);
    }
}
