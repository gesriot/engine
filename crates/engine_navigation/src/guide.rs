use glam::{Vec2, Vec3, Vec3Swizzles};

use crate::{
    map::NavMap,
    route::{Heading, Route},
    search::Search,
};

/// The end of a route counts as reached at this distance.
const ARRIVED: f32 = 0.1;
/// A character this far from its route needs a new one.
const STRAY: f32 = 0.5;
/// A route is checked again after this time even if nothing has changed.
const ROUTE_AGE: f64 = 2.0;
const RETRY: f64 = 0.5;
/// A goal that has moved faster than this is another one, in meters per second.
const GOAL_SPEED: f64 = 8.0;

/// Leads one character to a goal that may move. The route is kept and searched
/// again only when it is out of date.
#[derive(Clone, Debug, Default)]
pub struct Guide {
    route: Route,
    goal: Vec3,
    searched: f64,
    failed: Option<(Vec3, f64)>,
}

impl Guide {
    /// Where to go from here, or nothing if there is no way. `now` is the time
    /// of the simulation in seconds. After a failure it waits half a second.
    pub fn lead(
        &mut self,
        map: &NavMap,
        search: &mut Search,
        feet: Vec3,
        goal: Vec3,
        now: f64,
    ) -> Option<Heading> {
        let kept = self.route.follow(feet.xz()).filter(|heading| {
            heading.astray <= STRAY
                && goal.distance(self.goal) <= (heading.left * 0.1).clamp(ARRIVED, 2.0)
        });
        if kept.is_some() && now - self.searched < ROUTE_AGE {
            return kept.map(arrive);
        }
        if let Some((failed, at)) = self.failed
            && now - at < RETRY
            && f64::from(goal.distance(failed) - ARRIVED) <= GOAL_SPEED * (now - at)
        {
            // The failure may concern another goal than the kept route.
            return kept.map(arrive);
        }
        let found = map
            .place(feet)
            .zip(map.place(goal))
            .is_some_and(|(from, to)| search.find(map, from, to, &mut self.route));
        if !found {
            self.failed = Some((goal, now));
            if kept.is_some() {
                // The route led near this goal before it went out of reach.
                self.route.clear();
            }
            return None;
        }
        self.failed = None;
        self.goal = goal;
        self.searched = now;
        self.route.follow(feet.xz()).map(arrive)
    }

    /// Forget the route, for example after a teleport.
    pub fn reset(&mut self) {
        self.route.clear();
        self.failed = None;
    }

    pub fn route(&self) -> &Route {
        &self.route
    }
}

fn arrive(heading: Heading) -> Heading {
    if heading.left > ARRIVED {
        return heading;
    }
    Heading {
        direction: Vec2::ZERO,
        left: 0.0,
        ..heading
    }
}
