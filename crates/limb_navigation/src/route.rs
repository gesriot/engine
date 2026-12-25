use glam::Vec2;

/// A corner is behind once the character is this close to it.
const TURN_DISTANCE: f32 = 0.1;

/// The turns from a place to a goal. Follow it until it ends or until the
/// character has left it.
#[derive(Clone, Debug, Default)]
pub struct Route {
    pub(crate) corners: Vec<Vec2>,
    next: usize,
    /// The way from the next corner to the last one.
    rest: f32,
}

/// Where to go from a position on a route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heading {
    /// To the next turn, of unit length, or zero at the very end.
    pub direction: Vec2,
    /// The way left to the end, in meters.
    pub left: f32,
    /// How far the position is from the route.
    pub astray: f32,
}

impl Route {
    /// The turns with the start and the goal, on the horizontal plane.
    pub fn corners(&self) -> &[Vec2] {
        &self.corners
    }

    pub fn is_empty(&self) -> bool {
        self.corners.len() < 2
    }

    pub fn clear(&mut self) {
        self.corners.clear();
    }

    /// Begin to follow the corners that a search has written.
    pub(crate) fn restart(&mut self) {
        self.next = 1;
        self.rest = self
            .corners
            .iter()
            .skip(1)
            .zip(self.corners.iter().skip(2))
            .map(|(a, b)| a.distance(*b))
            .sum();
    }

    /// Pass the turns already made and look at the next one.
    pub fn follow(&mut self, position: Vec2) -> Option<Heading> {
        while let Some(&[previous, corner, after]) = self
            .next
            .checked_sub(1)
            .and_then(|previous| self.corners.get(previous..previous + 3))
            .and_then(|corners| corners.first_chunk::<3>())
        {
            let way = corner - position;
            if way.length() > TURN_DISTANCE && way.dot(corner - previous) > 0.0 {
                break;
            }
            self.next += 1;
            self.rest = (self.rest - corner.distance(after)).max(0.0);
        }
        let corner = *self.corners.get(self.next)?;
        let previous = self.corners[self.next - 1];
        let way = corner - position;
        let leg = corner - previous;
        let along = (leg.dot(position - previous) / leg.length_squared()).clamp(0.0, 1.0);
        let nearest = if along.is_finite() {
            previous + leg * along
        } else {
            corner
        };
        Some(Heading {
            direction: way.normalize_or_zero(),
            left: way.length() + self.rest,
            astray: position.distance(nearest),
        })
    }
}
