use super::{GraphPart, RawId};
use crate::ObjectFormat;
use std::collections::BinaryHeap;

const NONE: u32 = u32::MAX;

/// Tells whether a store changed since it was saved.
pub type StoreSignature = (Vec<RawId>, usize, bool);

/// The commits read so far, by number: a commit gets one when it is first named, as a commit, a
/// parent or a branch tip. Commits named but not read yet are where a stopped run continues.
#[derive(Clone)]
pub struct GraphStore {
    format: ObjectFormat,
    ids: Vec<u8>,
    times: Vec<i64>,
    /// Where each commit's parents start in `parents`; `NONE` until the commit is read.
    first_parent: Vec<u32>,
    parent_count: Vec<u32>,
    parents: Vec<u32>,
    /// Open-addressed table of numbers by id. Ids are hashes, so their bytes index it directly.
    slots: Vec<u32>,
    /// The commits read, in the order they are shown.
    order: Vec<u32>,
    /// Commits whose whole history is read, which later reads exclude.
    complete: Vec<u32>,
    /// Part of the history was left unread.
    stopped: bool,
}

impl GraphStore {
    pub fn new(format: ObjectFormat) -> Self {
        Self {
            format,
            ids: Vec::new(),
            times: Vec::new(),
            first_parent: Vec::new(),
            parent_count: Vec::new(),
            parents: Vec::new(),
            slots: vec![NONE; 1024],
            order: Vec::new(),
            complete: Vec::new(),
            stopped: false,
        }
    }

    pub fn format(&self) -> ObjectFormat {
        self.format
    }

    /// How many commits are read.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn order(&self) -> &[u32] {
        &self.order
    }

    /// One more than the largest number in use.
    pub fn numbers(&self) -> usize {
        self.times.len()
    }

    pub fn id(&self, number: u32) -> &[u8] {
        let width = self.format.width();
        &self.ids[number as usize * width..][..width]
    }

    pub fn raw(&self, number: u32) -> RawId {
        let mut raw = RawId::default();
        let id = self.id(number);
        raw[..id.len()].copy_from_slice(id);
        raw
    }

    pub fn time(&self, number: u32) -> i64 {
        self.times[number as usize]
    }

    pub fn is_read(&self, number: u32) -> bool {
        self.first_parent[number as usize] != NONE
    }

    pub fn parents(&self, number: u32) -> &[u32] {
        match self.first_parent[number as usize] {
            NONE => &[],
            first => &self.parents[first as usize..][..self.parent_count[number as usize] as usize],
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    pub fn set_stopped(&mut self) {
        self.stopped = true;
    }

    /// Everything asked for is read. What Git left out it does not have.
    pub fn set_complete(&mut self) {
        self.stopped = false;
        self.complete = self.head_numbers();
    }

    /// The commits nothing read continues. Together they reach everything read.
    pub fn heads(&self) -> Vec<RawId> {
        self.head_numbers()
            .into_iter()
            .map(|head| self.raw(head))
            .collect()
    }

    fn head_numbers(&self) -> Vec<u32> {
        let mut head = vec![true; self.numbers()];
        for &commit in &self.order {
            for &parent in self.parents(commit) {
                head[parent as usize] = false;
            }
        }
        (0..self.numbers() as u32)
            .filter(|&number| head[number as usize] && self.is_read(number))
            .collect()
    }

    pub fn signature(&self) -> StoreSignature {
        (self.complete(), self.len(), self.stopped)
    }

    pub fn complete(&self) -> Vec<RawId> {
        self.complete.iter().map(|&tip| self.raw(tip)).collect()
    }

    /// Commits named by a branch or a child, but not read.
    pub fn unread(&self) -> Vec<RawId> {
        (0..self.numbers() as u32)
            .filter(|&number| !self.is_read(number))
            .map(|number| self.raw(number))
            .collect()
    }

    fn slot(&self, id: &[u8]) -> usize {
        let mask = self.slots.len() - 1;
        let mut slot = prefix(id) as usize & mask;
        while self.slots[slot] != NONE && self.id(self.slots[slot]) != id {
            slot = (slot + 1) & mask;
        }
        slot
    }

    pub fn number(&self, id: &RawId) -> Option<u32> {
        let number = self.slots[self.slot(&id[..self.format.width()])];
        (number != NONE).then_some(number)
    }

    /// The number for an id, new when it was not named before.
    pub fn name(&mut self, id: &RawId) -> u32 {
        let id = &id[..self.format.width()];
        let slot = self.slot(id);
        if self.slots[slot] != NONE {
            return self.slots[slot];
        }
        let number = self.numbers() as u32;
        self.slots[slot] = number;
        self.ids.extend_from_slice(id);
        self.times.push(0);
        self.first_parent.push(NONE);
        self.parent_count.push(0);
        if self.numbers() * 2 > self.slots.len() {
            self.slots = vec![NONE; self.slots.len() * 2];
            for number in 0..self.numbers() as u32 {
                let slot = self.slot(self.id(number));
                self.slots[slot] = number;
            }
        }
        number
    }

    /// Adds a part and returns how many of its commits are new.
    pub fn add(&mut self, part: &GraphPart) -> usize {
        let before = self.len();
        for (time, id, parents) in part.commits() {
            let number = self.name(id);
            if self.is_read(number) {
                continue;
            }
            let first = self.parents.len() as u32;
            for parent in parents {
                let parent = self.name(parent);
                self.parents.push(parent);
            }
            self.times[number as usize] = time;
            self.first_parent[number as usize] = first;
            self.parent_count[number as usize] = parents.len() as u32;
            self.order.push(number);
        }
        self.len() - before
    }

    /// Orders the commits newest first with every commit before its parents. The result depends
    /// only on the commits, not on how they were read.
    pub fn sort(&mut self) {
        let mut children = vec![0_u32; self.numbers()];
        for &commit in &self.order {
            for &parent in self.parents(commit) {
                children[parent as usize] += 1;
            }
        }
        let entry = |number| (self.time(number), prefix(self.id(number)), number);
        let mut ready: BinaryHeap<_> = self
            .order
            .iter()
            .filter(|&&commit| children[commit as usize] == 0)
            .map(|&commit| entry(commit))
            .collect();
        let mut order = Vec::with_capacity(self.order.len());
        while let Some((_, _, commit)) = ready.pop() {
            order.push(commit);
            for &parent in self.parents(commit) {
                children[parent as usize] -= 1;
                if children[parent as usize] == 0 && self.is_read(parent) {
                    ready.push(entry(parent));
                }
            }
        }
        // Git history has no cycles; damaged data must still not lose commits.
        if order.len() == self.order.len() {
            self.order = order;
        }
    }

    /// Drops the commits none of `roots` reaches. Returns whether there were any.
    pub fn prune(&mut self, roots: impl IntoIterator<Item = RawId>) -> bool {
        let mut reached = vec![false; self.numbers()];
        let mut stack: Vec<_> = roots
            .into_iter()
            .filter_map(|id| self.number(&id))
            .collect();
        while let Some(number) = stack.pop() {
            if !std::mem::replace(&mut reached[number as usize], true) {
                stack.extend(self.parents(number));
            }
        }
        if reached.iter().all(|reached| *reached) {
            return false;
        }
        let mut kept = Self::new(self.format);
        for &commit in &self.order {
            if reached[commit as usize] {
                let mut part = GraphPart::default();
                part.push(
                    self.time(commit),
                    self.raw(commit),
                    self.parents(commit).iter().map(|&parent| self.raw(parent)),
                );
                kept.add(&part);
            }
        }
        // A tip that is not read yet has no child to name it.
        for number in 0..self.numbers() as u32 {
            if reached[number as usize] {
                kept.name(&self.raw(number));
            }
        }
        kept.stopped = self.stopped;
        kept.complete = if self.stopped {
            self.complete
                .iter()
                .filter(|&&tip| reached[tip as usize])
                .filter_map(|&tip| kept.number(&self.raw(tip)))
                .collect()
        } else {
            kept.head_numbers()
        };
        *self = kept;
        true
    }

    /// The bytes [`Self::decode`] reads back. Commits are written in their order, so a parent is
    /// a short distance; ids, dates and connections are all that is stored.
    pub fn encode(&self, boundary: &[u8]) -> Vec<u8> {
        let mut bytes = vec![
            match self.format {
                ObjectFormat::Sha1 => 1,
                ObjectFormat::Sha256 => 2,
            },
            u8::from(self.stopped),
        ];
        // Numbers in the file: read commits by position, then the unread ones.
        let mut position = vec![NONE; self.numbers()];
        for (index, &commit) in self.order.iter().enumerate() {
            position[commit as usize] = index as u32;
        }
        let unread: Vec<_> = (0..self.numbers() as u32)
            .filter(|&number| !self.is_read(number))
            .collect();
        for (index, &number) in unread.iter().enumerate() {
            position[number as usize] = (self.len() + index) as u32;
        }
        put(&mut bytes, boundary.len() as u64);
        bytes.extend_from_slice(boundary);
        put(&mut bytes, self.len() as u64);
        put(&mut bytes, unread.len() as u64);
        put(&mut bytes, self.complete.len() as u64);
        for &number in self.order.iter().chain(&unread) {
            bytes.extend_from_slice(self.id(number));
        }
        for &tip in &self.complete {
            put(&mut bytes, u64::from(position[tip as usize]));
        }
        let mut time = 0_i64;
        for (index, &commit) in self.order.iter().enumerate() {
            put_signed(&mut bytes, self.time(commit).wrapping_sub(time));
            time = self.time(commit);
            let parents = self.parents(commit);
            put(&mut bytes, parents.len() as u64);
            for &parent in parents {
                put_signed(
                    &mut bytes,
                    i64::from(position[parent as usize]) - index as i64,
                );
            }
        }
        bytes
    }

    /// Reads what [`Self::encode`] wrote, or `None` when it is damaged or was written for a
    /// different shallow boundary, replace refs or object format.
    /// Returns the store and the boundary it was saved with.
    pub fn decode(mut bytes: &[u8]) -> Option<(Self, Vec<u8>)> {
        let bytes = &mut bytes;
        let [format, stopped] = *take(bytes, 2)? else {
            return None;
        };
        let format = match format {
            1 => ObjectFormat::Sha1,
            2 => ObjectFormat::Sha256,
            _ => return None,
        };
        if stopped > 1 {
            return None;
        }
        let length = get(bytes)?;
        let boundary = take(bytes, length)?.to_vec();
        let (read, unread, complete) = (get(bytes)?, get(bytes)?, get(bytes)?);
        let numbers = read.checked_add(unread)?;
        let width = format.width();
        let ids = take(bytes, numbers.checked_mul(width)?)?;
        let mut store = Self::new(format);
        store.slots = vec![NONE; (numbers * 2 + 2).next_power_of_two().max(1024)];
        store.ids.reserve(ids.len());
        store.times.reserve(numbers);
        store.first_parent.reserve(numbers);
        store.parent_count.reserve(numbers);
        store.order.reserve(read);
        store.parents.reserve(read);
        for id in ids.chunks_exact(width) {
            let mut raw = RawId::default();
            raw[..width].copy_from_slice(id);
            store.name(&raw);
        }
        if store.numbers() != numbers {
            return None;
        }
        for _ in 0..complete {
            let tip = get(bytes)?;
            store
                .complete
                .push((tip < read).then(|| u32::try_from(tip).ok())??);
        }
        let mut time = 0_i64;
        for index in 0..read {
            time = time.wrapping_add(get_signed(bytes)?);
            store.times[index] = time;
            store.first_parent[index] = store.parents.len() as u32;
            let parents = get(bytes)?;
            // Every parent takes at least one byte.
            if parents > bytes.len() {
                return None;
            }
            for _ in 0..parents {
                let parent = usize::try_from(get_signed(bytes)?.checked_add(index as i64)?).ok()?;
                store
                    .parents
                    .push((parent < numbers).then(|| u32::try_from(parent).ok())??);
            }
            store.parent_count[index] = parents as u32;
            store.order.push(index as u32);
        }
        store.stopped = stopped == 1;
        bytes.is_empty().then_some((store, boundary))
    }
}

fn prefix(id: &[u8]) -> u64 {
    u64::from_le_bytes(id[..8].try_into().expect("ids have at least 20 bytes"))
}

fn put(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn put_signed(bytes: &mut Vec<u8>, value: i64) {
    put(bytes, ((value << 1) ^ (value >> 63)) as u64);
}

fn take<'a>(bytes: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (head, tail) = bytes.split_at_checked(length)?;
    *bytes = tail;
    Some(head)
}

fn get_u64(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = take(bytes, 1)?[0];
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

fn get(bytes: &mut &[u8]) -> Option<usize> {
    usize::try_from(get_u64(bytes)?).ok()
}

fn get_signed(bytes: &mut &[u8]) -> Option<i64> {
    let value = get_u64(bytes)?;
    Some((value >> 1) as i64 ^ -((value & 1) as i64))
}
