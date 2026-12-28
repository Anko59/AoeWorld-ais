//! Some reads already know their exact length from the last delivery.
//! Carry it through a guest's map(...).collect() so even a client that
//! keeps a different record for each unit allocates its list just once.

pub(super) fn roster<I: Iterator>(items: I, count: Option<usize>) -> impl Iterator<Item = I::Item> {
    Roster { items, count }
}

struct Roster<I> {
    items: I,
    count: Option<usize>,
}

impl<I: Iterator> Iterator for Roster<I> {
    type Item = I::Item;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let item = self.items.next()?;
        if let Some(count) = &mut self.count {
            *count -= 1;
        }
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self.count {
            Some(n) => (n, Some(n)),
            None => self.items.size_hint(),
        }
    }

    #[inline]
    fn fold<B, F: FnMut(B, I::Item) -> B>(self, init: B, f: F) -> B {
        self.items.fold(init, f)
    }
}
