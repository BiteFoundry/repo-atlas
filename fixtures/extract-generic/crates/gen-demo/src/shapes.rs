pub trait Shape {
    fn area(&self) -> u32;

    fn label(&self) -> &'static str {
        "shape"
    }
}

pub trait Scale {
    fn factor() -> u32 {
        1
    }
}

pub struct Square(pub u32);
pub struct Circle(pub u32);
/// only ever used as `&dyn Shape`
pub struct Unused;

impl Shape for Square {
    fn area(&self) -> u32 {
        self.0 * self.0
    }

    fn label(&self) -> &'static str {
        "square"
    }
}

impl Shape for Circle {
    fn area(&self) -> u32 {
        3 * self.0 * self.0
    }

    fn label(&self) -> &'static str {
        "circle"
    }
}

impl Shape for Unused {
    fn area(&self) -> u32 {
        0
    }
}

impl Scale for Square {
    fn factor() -> u32 {
        2
    }
}

impl Scale for Circle {
    fn factor() -> u32 {
        3
    }
}

impl Scale for Unused {}

/// forwarding impl: `T` is whatever the caller's reference points to
impl<T: Shape + ?Sized> Shape for &T {
    fn area(&self) -> u32 {
        T::area(self)
    }
}

pub struct Holder<T> {
    pub item: T,
}

impl<T: Shape> Holder<T> {
    /// the field's type comes from `Holder<Square>` in main
    pub fn run(&self) -> u32 {
        self.item.area()
    }
}
