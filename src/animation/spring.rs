#[derive(Debug, Clone)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub epsilon: f32,
}

impl Spring {
    pub fn new(initial: f32, stiffness: f32, damping_ratio: f32) -> Self {
        let damping = 2.0 * damping_ratio * stiffness.sqrt();
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
            epsilon: 0.08,
        }
    }

    pub fn with_epsilon(mut self, epsilon: f32) -> Self {
        self.epsilon = epsilon;
        self
    }

    #[inline]
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    #[inline]
    pub fn snap(&mut self, val: f32) {
        self.value = val;
        self.target = val;
        self.velocity = 0.0;
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() <= self.epsilon && self.velocity.abs() <= 0.35
    }

    /// Sub-stepped semi-implicit Euler integration for frame-rate independence (60–165+ Hz).
    /// Returns `true` if still moving, `false` if settled.
    pub fn step(&mut self, dt: f32, speed_mul: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            self.snap(self.target);
            return false;
        }
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let total_dt = (dt * speed_mul).clamp(0.0001, 0.05);
        let substeps = ((total_dt / 0.004).ceil() as usize).clamp(1, 12);
        let h = total_dt / substeps as f32;

        for _ in 0..substeps {
            let disp = self.value - self.target;
            let accel = -self.stiffness * disp - self.damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }

        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}
