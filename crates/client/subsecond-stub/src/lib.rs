//! The three entry points dioxus-core 0.7.10 calls, with hot-patching absent: no dlopen, no mmap,
//! no wasm-bindgen. A component's address is what upstream returns when no patch is loaded.
use std::marker::PhantomData;
use std::sync::Arc;

pub struct JumpTable;
/// # Safety
/// None: there is never a table.
// unsafe-fn-no-op-ok: upstream's signature, which `dioxus-core` calls inside `unsafe`.
pub unsafe fn get_jump_table() -> Option<&'static JumpTable> {
    None
}
pub fn register_handler(_handler: Arc<dyn Fn() + Send + Sync + 'static>) {}

pub struct HotFnPtr(pub u64);

pub trait HotFunction<Args, Marker> {
    type Return;
    fn call_it(&mut self, args: Args) -> Self::Return;
}
pub struct M0;
pub struct M1;
impl<T: FnMut() -> R, R> HotFunction<(), M0> for T {
    type Return = R;
    fn call_it(&mut self, _: ()) -> R {
        self()
    }
}
impl<T: FnMut(A) -> R, A, R> HotFunction<(A,), M1> for T {
    type Return = R;
    fn call_it(&mut self, (a,): (A,)) -> R {
        self(a)
    }
}

pub struct HotFn<A, M, F: HotFunction<A, M>> {
    inner: F,
    _marker: PhantomData<(A, M)>,
}
impl<A, M, F: HotFunction<A, M>> HotFn<A, M, F> {
    pub const fn current(f: F) -> HotFn<A, M, F> {
        HotFn {
            inner: f,
            _marker: PhantomData,
        }
    }
    pub fn call(&mut self, args: A) -> F::Return {
        self.inner.call_it(args)
    }
    pub fn ptr_address(&self) -> HotFnPtr {
        if size_of::<F>() == size_of::<fn()>() {
            // SAFETY: the sizes match, so this reads `inner` whole. `F` is then a `fn` pointer,
            // as upstream assumes, and the integer is only compared, never called.
            let ptr: usize = unsafe { std::mem::transmute_copy(&self.inner) };
            return HotFnPtr(ptr as u64);
        }
        HotFnPtr(<F as HotFunction<A, M>>::call_it as *const () as usize as u64)
    }
}
