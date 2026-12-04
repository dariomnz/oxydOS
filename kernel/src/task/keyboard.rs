use crate::println;
use core::{
    pin::Pin,
    task::{Context, Poll},
};

static SCANCODE_QUEUE: Once<ArrayQueue<u8>> = Once::new();
/// ASCII bytes decoded from the scancodes, ready for user programs to `read`.
static INPUT_QUEUE: Once<ArrayQueue<u8>> = Once::new();

pub(crate) fn add_scancode(scancode: u8) {
    if let Some(queue) = SCANCODE_QUEUE.get() {
        if queue.push(scancode).is_err() {
            println!("WARNING: scancode queue full; dropping keyboard input");
        } else {
            WAKER.wake();
        }
    } else {
        println!("WARNING: scancode queue uninitialized");
    }
}

/// Drain up to `buf.len()` decoded bytes. Returns the number actually read;
/// `0` means no key has been pressed since the last call.
pub fn read_input(buf: &mut [u8]) -> usize {
    let Some(queue) = INPUT_QUEUE.get() else {
        return 0;
    };
    let count = buf.len().min(queue.len());
    for slot in buf.iter_mut().take(count) {
        *slot = queue.pop().unwrap();
    }
    count
}

pub struct ScancodeStream {
    _private: (),
}

impl ScancodeStream {
    pub fn new() -> Self {
        SCANCODE_QUEUE.call_once(|| ArrayQueue::new(100));
        INPUT_QUEUE.call_once(|| ArrayQueue::new(128));
        ScancodeStream { _private: () }
    }
}

impl Stream for ScancodeStream {
    type Item = u8;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<u8>> {
        let queue = SCANCODE_QUEUE.get().expect("not initialized");
        // fast path
        if let Some(scancode) = queue.pop() {
            return Poll::Ready(Some(scancode));
        }

        WAKER.register(&cx.waker());
        match queue.pop() {
            Some(scancode) => {
                WAKER.take();
                Poll::Ready(Some(scancode))
            }
            None => Poll::Pending,
        }
    }
}

use crossbeam_queue::ArrayQueue;
use futures::{Stream, stream::StreamExt, task::AtomicWaker};
use pc_keyboard::{DecodedKey, HandleControl, PS2Keyboard, ScancodeSet1, layouts};
use spin::once::Once;

static WAKER: AtomicWaker = AtomicWaker::new();

/// Decode scancodes in the async task (not in the IRQ handler) and push the
/// resulting ASCII bytes into `INPUT_QUEUE` for user programs.
pub async fn decode_keypresses() {
    let mut scancodes = ScancodeStream::new();
    let mut keyboard = PS2Keyboard::new(
        ScancodeSet1::new(),
        layouts::Us104Key,
        HandleControl::Ignore,
    );

    while let Some(scancode) = scancodes.next().await {
        if let Ok(Some(key_event)) = keyboard.add_byte(scancode) {
            if let Some(key) = keyboard.process_keyevent(key_event) {
                if let DecodedKey::Unicode(character) = key {
                    let _ = INPUT_QUEUE.get().unwrap().push(character as u8);
                }
            }
        }
    }
}
