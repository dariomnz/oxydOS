use core::ptr;

#[repr(transparent)]
pub struct VolatileCell<T> {
    value: T,
}

impl<T> VolatileCell<T> {
    #[allow(dead_code)]
    pub fn write(&mut self, value: T) {
        unsafe {
            ptr::write_volatile(&mut self.value as *mut T, value);
        }
    }
    #[allow(dead_code)]
    pub fn read(&self) -> T {
        unsafe { ptr::read_volatile(&self.value as *const T) }
    }
}
