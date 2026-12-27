//! The Direct3D 12 device that ray tracing runs on, next to the game's Direct3D 11 one, and the small things that
//! everything on it needs: a command list per frame, buffers, descriptors, compute shaders and timing.

use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_12_0,
            Direct3D12::*,
            Dxgi::{Common::*, IDXGIAdapter},
        },
        System::{
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{GUID, HRESULT, IUnknown, Interface, s, w},
};

/// Frames that may be on their way at once.
pub const FRAMES: usize = 3;
const DESCRIPTORS: u32 = 8192;
/// The root parameter that is the whole descriptor heap, as in `shaders/rt/common.hlsli`.
const ROOT_HEAP: u32 = 6;
use super::bridge::Bridge;
use crate::log;

const TIMESTAMPS: u32 = 64;

type CreateDeviceFn = unsafe extern "system" fn(*mut c_void, i32, *const GUID, *mut *mut c_void) -> HRESULT;

pub fn text(error: windows::core::Error) -> String {
    format!("{} ({:#010x})", error.message(), error.code().0)
}

/// A queue and what is recorded for it.
struct Lane {
    kind: D3D12_COMMAND_LIST_TYPE,
    queue: ID3D12CommandQueue,
    list: ID3D12GraphicsCommandList4,
    allocators: Vec<ID3D12CommandAllocator>,
}

impl Lane {
    fn new(device: &ID3D12Device5, kind: D3D12_COMMAND_LIST_TYPE) -> Result<Lane, String> {
        // SAFETY: plain Direct3D 12 calls; every result is checked.
        unsafe {
            Ok(Lane {
                kind,
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).map_err(|e| format!("queue: {}", text(e)))?,
                list: device.CreateCommandList1(0, kind, D3D12_COMMAND_LIST_FLAG_NONE).map_err(|e| format!("command list: {}", text(e)))?,
                allocators: (0..FRAMES).map(|_| device.CreateCommandAllocator(kind)).collect::<Result<_, _>>().map_err(|e| format!("allocator: {}", text(e)))?,
            })
        }
    }
}

struct Slot {
    upload: ID3D12Resource,
    mapped: *mut u8,
    used: u64,
    /// The fence's value once the GPU is through with it.
    value: u64,
    /// Names of the timestamps in this frame, in order.
    marks: Vec<&'static str>,
}

/// A compute shader, and which of its numbers are textures: 1 one that it reads, 2 one that it writes (`tools/uses.py`).
pub struct Pass {
    state: ID3D12PipelineState,
    uses: [u8; 16],
}

const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITTEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

pub struct Gpu {
    pub device: ID3D12Device5,
    /// What the graphics card can do.
    pub card: &'static super::card::Card,
    /// The texture that each descriptor shows, and whether shaders write through it. 0 for anything else.
    views: Vec<(usize, bool)>,
    /// The textures that are not in the common state at this point of the list.
    states: HashMap<usize, (ID3D12Resource, D3D12_RESOURCE_STATES)>,
    /// Descriptors of textures that every pass of this list may read.
    read_by_all: Vec<u32>,
    /// Of the lane in use.
    pub queue: ID3D12CommandQueue,
    pub list: ID3D12GraphicsCommandList4,
    lane: Lane,
    other: Option<Lane>,
    slots: Vec<Slot>,
    upload_size: u64,
    current: usize,
    fence: ID3D12Fence,
    value: u64,
    event: HANDLE,
    heap: ID3D12DescriptorHeap,
    heap_step: usize,
    next_descriptor: u32,
    free_descriptors: Vec<u32>,
    root: Option<ID3D12RootSignature>,
    /// Resources the GPU may still use, with the fence's value after which it doesn't.
    retired: VecDeque<(u64, Retired)>,
    queries: ID3D12QueryHeap,
    query_results: ID3D12Resource,
    query_mapped: *const u64,
    ticks_per_ms: f64,
    pub timings: Vec<(&'static str, f64)>,
    /// Lets the GPU run a number of shaders from a buffer.
    dispatch: ID3D12CommandSignature,
    /// While true, passes may overlap: nothing waits for the one before.
    beside: bool,
}

#[allow(dead_code)]
enum Retired {
    Resource(ID3D12Resource),
    Descriptor(u32),
}

// SAFETY: only the render thread uses it; it is made there as well.
unsafe impl Send for Gpu {}

/// A place in this frame's upload memory.
pub struct Upload {
    pub address: u64,
    pub resource: ID3D12Resource,
    pub offset: u64,
    pub mapped: *mut u8,
}

impl Upload {
    pub fn write<T: Copy>(&self, at: usize, data: &[T]) {
        // SAFETY: `at` and the length stay inside what was asked for.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), self.mapped.add(at), size_of_val(data)) }
    }
}

impl Gpu {
    /// A device on the same graphics card as `adapter`, with this many bytes of upload memory per frame.
    pub fn new(adapter: &IDXGIAdapter, upload_size: u64) -> Result<Gpu, String> {
        // SAFETY: plain Direct3D 12 start-up; every result is checked.
        unsafe {
            let library = LoadLibraryW(w!("d3d12.dll")).map_err(|e| format!("d3d12.dll: {}", text(e)))?;
            let create = GetProcAddress(library, s!("D3D12CreateDevice")).ok_or("d3d12.dll has no D3D12CreateDevice")?;
            let create: CreateDeviceFn = std::mem::transmute(create);
            let mut device = std::ptr::null_mut();
            create(adapter.as_raw(), D3D_FEATURE_LEVEL_12_0.0, &ID3D12Device::IID, &mut device).ok().map_err(|e| format!("D3D12CreateDevice: {}", text(e)))?;
            let device: ID3D12Device5 = ID3D12Device::from_raw(device).cast().map_err(|e| format!("ID3D12Device5: {}", text(e)))?;

            let card = super::card::of(&device, adapter);

            let make = |what: &str| { let what = what.to_owned(); move |e| format!("{what}: {}", text(e)) };
            let lane = Lane::new(&device, D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let mut slots = Vec::new();
            for _ in 0..FRAMES {
                let upload = buffer_on(&device, D3D12_HEAP_TYPE_UPLOAD, upload_size, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?;
                let mut mapped = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut mapped)).map_err(make("upload memory"))?;
                slots.push(Slot {
                    upload,
                    mapped: mapped.cast(),
                    used: 0,
                    value: 0,
                    marks: Vec::new(),
                });
            }
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: DESCRIPTORS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(make("descriptors"))?;
            let mut queries: Option<ID3D12QueryHeap> = None;
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: TIMESTAMPS * FRAMES as u32, NodeMask: 0 },
                    &mut queries,
                )
                .map_err(make("timestamps"))?;
            let query_results =
                buffer_on(&device, D3D12_HEAP_TYPE_READBACK, u64::from(TIMESTAMPS) * FRAMES as u64 * 8, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
            let mut query_mapped = std::ptr::null_mut();
            query_results.Map(0, None, Some(&mut query_mapped)).map_err(make("timestamps"))?;
            let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
            let signature = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 };
            let mut dispatch: Option<ID3D12CommandSignature> = None;
            device.CreateCommandSignature(&signature, None, &mut dispatch).map_err(make("command signature"))?;
            Ok(Gpu {
                card,
                views: Vec::new(),
                states: HashMap::new(),
                read_by_all: Vec::new(),
                dispatch: dispatch.ok_or("no command signature")?,
                beside: false,
                upload_size,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(make("fence"))?,
                value: 0,
                event: CreateEventW(None, false, false, None).map_err(make("event"))?,
                heap_step: device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize,
                heap,
                next_descriptor: 0,
                free_descriptors: Vec::new(),
                root: None,
                retired: VecDeque::new(),
                queries: queries.ok_or("no timestamps")?,
                query_results,
                query_mapped: query_mapped.cast(),
                ticks_per_ms: lane.queue.GetTimestampFrequency().map(|f| f as f64 / 1000.0).unwrap_or(1.0),
                timings: Vec::new(),
                slots,
                current: 0,
                queue: lane.queue.clone(),
                list: lane.list.clone(),
                lane,
                other: None,
                device,
            })
        }
    }

    /// Sends the work to the graphics queue, which follows Direct3D 11 fastest, or to the one for computing. AMD's swap chain shows
    /// its pictures through the graphics queue, and would have to wait there for whatever this work waits for.
    /// True if that is a change. Not between `begin` and `end`.
    pub fn compute_queue(&mut self, on: bool) -> Result<bool, String> {
        let kind = if on { D3D12_COMMAND_LIST_TYPE_COMPUTE } else { D3D12_COMMAND_LIST_TYPE_DIRECT };
        if self.lane.kind == kind {
            return Ok(false);
        }
        self.idle();
        let next = match self.other.take() {
            Some(lane) => lane,
            None => Lane::new(&self.device, kind)?,
        };
        self.other = Some(std::mem::replace(&mut self.lane, next));
        (self.queue, self.list) = (self.lane.queue.clone(), self.lane.list.clone());
        // SAFETY: a live queue.
        self.ticks_per_ms = unsafe { self.queue.GetTimestampFrequency() }.map(|f| f as f64 / 1000.0).unwrap_or(1.0);
        Ok(true)
    }

    /// The kind of lists that the queue takes.
    pub fn kind(&self) -> D3D12_COMMAND_LIST_TYPE {
        self.lane.kind
    }

    /// Starts the command list of a frame. Waits if the GPU is more than `FRAMES` behind.
    pub fn begin(&mut self) -> Result<(), String> {
        self.current = (self.current + 1) % FRAMES;
        let wanted = self.slots[self.current].value;
        self.wait(wanted)?;
        self.read_timings();
        // SAFETY: the GPU is through with this slot.
        unsafe {
            let done = self.fence.GetCompletedValue();
            while self.retired.front().is_some_and(|(value, _)| *value <= done) {
                if let Some((_, Retired::Descriptor(index))) = self.retired.pop_front() {
                    self.free_descriptors.push(index);
                }
            }
            let slot = &mut self.slots[self.current];
            slot.used = 0;
            slot.marks.clear();
            let allocator = &self.lane.allocators[self.current];
            allocator.Reset().map_err(text)?;
            self.list.Reset(allocator, None).map_err(text)?;
            self.list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            if let Some(root) = &self.root {
                self.list.SetComputeRootSignature(root);
                // The shaders find every texture and buffer by its number in the heap.
                self.list.SetComputeRootDescriptorTable(ROOT_HEAP, self.heap.GetGPUDescriptorHandleForHeapStart());
            }
        }
        self.mark("start");
        Ok(())
    }

    /// Ends the list and sends it to the GPU, after what the bridge has handed over.
    pub fn end(&mut self, bridge: &mut Bridge) -> Result<(), String> {
        self.settle();
        self.mark("end");
        // SAFETY: the list was started by `begin`.
        unsafe {
            let first = self.current as u32 * TIMESTAMPS;
            let count = self.slots[self.current].marks.len() as u32;
            self.list.ResolveQueryData(&self.queries, D3D12_QUERY_TYPE_TIMESTAMP, first, count, &self.query_results, u64::from(first) * 8);
            self.list.Close().map_err(text)?;
            bridge.execute(&self.queue, &self.list.cast().map_err(text)?)?;
            self.value += 1;
            self.queue.Signal(&self.fence, self.value).map_err(text)?;
            self.slots[self.current].value = self.value;
        }
        Ok(())
    }

    fn wait(&self, value: u64) -> Result<(), String> {
        self.wait_for(&self.fence, value)
    }

    /// Waits until the GPU has finished everything.
    pub fn idle(&self) {
        let _ = self.wait(self.value);
    }

    /// Runs a shader over a picture of this size, with these numbers as its `P0` to `P3`.
    pub fn run(&mut self, name: &'static str, pass: &Pass, numbers: &[u32], size: [u32; 2]) {
        self.ready_for(name, pass, numbers);
        // SAFETY: the pipelines share one root signature, whose first parameter takes up to 16 numbers.
        unsafe {
            self.list.SetPipelineState(&pass.state);
            self.list.SetComputeRoot32BitConstants(0, numbers.len().min(16) as u32, numbers.as_ptr().cast(), 0);
            self.list.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
        }
        self.done(name);
    }

    /// Runs a shader as often as the first three numbers of a buffer say.
    pub fn run_counted(&mut self, name: &'static str, pass: &Pass, numbers: &[u32], counts: &ID3D12Resource) {
        self.ready_for(name, pass, numbers);
        // SAFETY: as above; the buffer is in the state for it.
        unsafe {
            self.list.SetPipelineState(&pass.state);
            self.list.SetComputeRoot32BitConstants(0, numbers.len().min(16) as u32, numbers.as_ptr().cast(), 0);
            self.list.ExecuteIndirect(&self.dispatch, 1, counts, 0, None, 0);
        }
        self.done(name);
    }

    /// Textures that every pass from here to the end of the list may read, by their descriptors.
    pub fn read_by_all(&mut self, views: &[u32]) {
        self.read_by_all = views.to_vec();
    }

    /// Brings a texture into a state for what comes next in the list. `end` takes all of them back to the common state, in
    /// which the next list and Direct3D 11 expect them.
    pub fn want(&mut self, resource: &ID3D12Resource, state: D3D12_RESOURCE_STATES) {
        let key = resource.as_raw() as usize;
        let before = self.states.get(&key).map_or(D3D12_RESOURCE_STATE_COMMON, |(_, state)| *state);
        if before != state {
            transitions(&self.list, &[(resource, before, state)]);
            self.states.insert(key, (resource.clone(), state));
        }
    }

    /// Brings every texture that a pass uses into the state for it. Direct3D 12 wants to be told each time a texture goes from
    /// being written to being read or back.
    fn ready_for(&mut self, name: &'static str, pass: &Pass, numbers: &[u32]) {
        let mut wanted: Vec<(usize, D3D12_RESOURCE_STATES)> = Vec::with_capacity(self.read_by_all.len() + 8);
        for view in &self.read_by_all {
            match self.views.get(*view as usize) {
                Some(&(texture, _)) if texture != 0 => wanted.push((texture, READ)),
                _ => {}
            }
        }
        for (&number, &kind) in numbers.iter().zip(&pass.uses) {
            // A number that is no descriptor stands for "no texture".
            let Some(&(texture, writes)) = self.views.get(number as usize) else { continue };
            if kind == 0 || texture == 0 {
                continue;
            }
            if writes != (kind == 2) {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| log!("error: pass {name} got a descriptor of the wrong kind"));
            }
            match wanted.iter_mut().find(|(other, _)| *other == texture) {
                // A pass doesn't read what it writes.
                Some(entry) if kind == 2 => entry.1 = WRITTEN,
                Some(_) => {}
                None => wanted.push((texture, if kind == 2 { WRITTEN } else { READ })),
            }
        }
        let mut changes = Vec::with_capacity(wanted.len());
        for (texture, state) in wanted {
            let before = self.states.get(&texture).map_or(D3D12_RESOURCE_STATE_COMMON, |(_, state)| *state);
            if before != state {
                let pointer = texture as *mut c_void;
                // SAFETY: a texture whose descriptor is in use is alive.
                let Some(resource) = (unsafe { ID3D12Resource::from_raw_borrowed(&pointer) }) else { continue };
                self.states.insert(texture, (resource.clone(), state));
                changes.push((texture, before, state));
            }
        }
        if !changes.is_empty() {
            let changes: Vec<_> = changes.iter().filter_map(|(texture, before, after)| Some((&self.states.get(texture)?.0, *before, *after))).collect();
            transitions(&self.list, &changes);
        }
    }

    /// Every texture back to the common state.
    fn settle(&mut self) {
        let changes: Vec<_> = self.states.values().map(|(resource, state)| (resource, *state, D3D12_RESOURCE_STATE_COMMON)).collect();
        if !changes.is_empty() {
            transitions(&self.list, &changes);
        }
        self.states.clear();
        self.read_by_all.clear();
    }

    fn done(&mut self, name: &'static str) {
        if !self.beside {
            self.barrier();
            self.mark(name);
        }
    }

    /// The passes in `work` don't need each other's results and may run at the same time. They are timed as one.
    pub fn beside(&mut self, name: &'static str, work: impl FnOnce(&mut Gpu)) {
        self.beside = true;
        work(self);
        self.beside = false;
        self.done(name);
    }

    pub fn mark(&mut self, name: &'static str) {
        let slot = &mut self.slots[self.current];
        if (slot.marks.len() as u32) < TIMESTAMPS {
            let index = self.current as u32 * TIMESTAMPS + slot.marks.len() as u32;
            slot.marks.push(name);
            // SAFETY: inside the heap.
            unsafe { self.list.EndQuery(&self.queries, D3D12_QUERY_TYPE_TIMESTAMP, index) };
        }
    }

    /// The time from each mark to the next one, in milliseconds.
    fn read_timings(&mut self) {
        let marks = &self.slots[self.current].marks;
        if marks.len() < 2 {
            return;
        }
        // SAFETY: the frame of this slot is done, so its results are there.
        let at = |i: usize| unsafe { self.query_mapped.add(self.current * TIMESTAMPS as usize + i).read_volatile() };
        self.timings = (1..marks.len()).map(|i| (marks[i], at(i).wrapping_sub(at(i - 1)) as f64 / self.ticks_per_ms)).collect();
    }

    /// Memory that the CPU writes and this frame's commands read. None if the frame has used all of it.
    pub fn upload(&mut self, size: u64, align: u64) -> Option<Upload> {
        let slot = &mut self.slots[self.current];
        let offset = slot.used.next_multiple_of(align);
        if offset + size > self.upload_size {
            return None;
        }
        slot.used = offset + size;
        // SAFETY: inside the mapped buffer.
        unsafe {
            Some(Upload { address: slot.upload.GetGPUVirtualAddress() + offset, resource: slot.upload.clone(), offset, mapped: slot.mapped.add(offset as usize) })
        }
    }

    /// Constants for a shader.
    pub fn constants<T: Copy>(&mut self, data: &[T]) -> u64 {
        let upload = self.upload(size_of_val(data).next_multiple_of(256) as u64, 256).expect("upload memory for constants");
        upload.write(0, data);
        upload.address
    }

    pub fn buffer(&self, size: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource, String> {
        buffer_on(&self.device, D3D12_HEAP_TYPE_DEFAULT, size, flags, state)
    }

    pub fn readback_buffer(&self, size: u64) -> Result<ID3D12Resource, String> {
        buffer_on(&self.device, D3D12_HEAP_TYPE_READBACK, size, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)
    }

    /// Keeps a resource until the GPU is through with what was sent so far and with this frame.
    pub fn retire(&mut self, resource: ID3D12Resource) {
        self.retired.push_back((self.value + 1, Retired::Resource(resource)));
    }

    pub fn retire_descriptor(&mut self, index: u32) {
        self.retired.push_back((self.value + 1, Retired::Descriptor(index)));
    }

    fn descriptor(&mut self) -> (u32, D3D12_CPU_DESCRIPTOR_HANDLE) {
        let index = self.free_descriptors.pop().unwrap_or_else(|| {
            self.next_descriptor += 1;
            assert!(self.next_descriptor < DESCRIPTORS, "out of descriptors");
            self.next_descriptor - 1
        });
        self.shows(index, 0, false);
        // SAFETY: inside the heap.
        let start = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        (index, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + index as usize * self.heap_step })
    }

    /// A descriptor for reading a texture; its index is what the shaders use.
    pub fn srv(&mut self, resource: &ID3D12Resource, description: Option<&D3D12_SHADER_RESOURCE_VIEW_DESC>) -> u32 {
        let (index, handle) = self.descriptor();
        // SAFETY: a free descriptor.
        unsafe { self.device.CreateShaderResourceView(resource, description.map(std::ptr::from_ref), handle) };
        self.shows(index, resource.as_raw() as usize, false);
        index
    }

    fn shows(&mut self, index: u32, texture: usize, writes: bool) {
        if self.views.len() <= index as usize {
            self.views.resize(index as usize + 1, (0, false));
        }
        self.views[index as usize] = (texture, writes);
    }

    pub fn uav(&mut self, resource: &ID3D12Resource) -> u32 {
        let (index, handle) = self.descriptor();
        // SAFETY: as above.
        unsafe { self.device.CreateUnorderedAccessView(resource, None, None, handle) };
        self.shows(index, resource.as_raw() as usize, true);
        index
    }

    /// A buffer that shaders read by the byte.
    pub fn raw_srv(&mut self, resource: &ID3D12Resource, size: u32) -> u32 {
        let description = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: size / 4, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
            },
        };
        self.srv(resource, Some(&description))
    }

    /// A buffer that shaders write by the byte.
    pub fn raw_uav(&mut self, resource: &ID3D12Resource, size: u32) -> u32 {
        let (index, handle) = self.descriptor();
        let description = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: size / 4, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW },
            },
        };
        // SAFETY: as above.
        unsafe { self.device.CreateUnorderedAccessView(resource, None, Some(&description), handle) };
        index
    }

    /// A texture that only the GPU uses, readable and writable by shaders.
    pub fn texture(&mut self, size: [u32; 2], format: DXGI_FORMAT) -> Result<Texture, String> {
        // Read and written in turn without changes of state, as the shared ones are.
        let flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS;
        let description = texture_description(size, format, 1, 1, flags);
        let resource = self.committed(&description, D3D12_RESOURCE_STATE_COMMON)?;
        let (srv, uav) = (self.srv(&resource, None), self.uav(&resource));
        Ok(Texture { resource, srv, uav })
    }

    pub fn committed(&self, description: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource, String> {
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: a complete description.
        unsafe {
            self.device
                .CreateCommittedResource(&heap(D3D12_HEAP_TYPE_DEFAULT), D3D12_HEAP_FLAG_NONE, description, state, None, &mut resource)
                .map_err(|e| format!("a texture of {}x{}: {}", description.Width, description.Height, text(e)))?;
        }
        resource.ok_or_else(|| "no texture".into())
    }

    pub fn retire_texture(&mut self, texture: Texture) {
        self.retire(texture.resource);
        self.retire_descriptor(texture.srv);
        self.retire_descriptor(texture.uav);
    }

    /// A compute shader. All of them carry the same root signature.
    pub fn pipeline(&mut self, name: &str, code: &[u8], uses: &[u8; 16]) -> Result<Pass, String> {
        // SAFETY: `code` is a complete shader container.
        unsafe {
            if self.root.is_none() {
                self.root = Some(self.device.CreateRootSignature(0, code).map_err(|e| format!("root signature: {}", text(e)))?);
            }
            let root = self.root.clone();
            let mut description = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let pipeline = self.device.CreateComputePipelineState(&description).map_err(|e| format!("shader {name}: {}", text(e)));
            std::mem::ManuallyDrop::drop(&mut description.pRootSignature);
            Ok(Pass { state: pipeline?, uses: *uses })
        }
    }

    /// Copies uploaded rows into a part of a texture, which has to be in the common state.
    pub fn copy_to_texture(&mut self, upload: &Upload, footprint: D3D12_SUBRESOURCE_FOOTPRINT, texture: &ID3D12Resource, part: u32) {
        self.want(texture, D3D12_RESOURCE_STATE_COPY_DEST);
        let mut from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(upload.resource.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: upload.offset, Footprint: footprint } },
        };
        let mut to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(texture.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: part },
        };
        // SAFETY: the footprint fits both; the references taken for the locations are given back.
        unsafe {
            self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            std::mem::ManuallyDrop::drop(&mut from.pResource);
            std::mem::ManuallyDrop::drop(&mut to.pResource);
        }
    }

    /// Everything written so far is visible to what comes next.
    pub fn barrier(&self) {
        let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
        // SAFETY: a UAV barrier without a resource stands for all of them.
        unsafe { self.list.ResourceBarrier(&[barrier]) };
    }

    pub fn transition(&self, resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) {
        self.transitions(&[(resource, before, after)]);
    }

    pub fn transitions(&self, changes: &[(&ID3D12Resource, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)]) {
        transitions(&self.list, changes);
    }

    /// Waits for a value of any fence.
    pub fn wait_for(&self, fence: &ID3D12Fence, value: u64) -> Result<(), String> {
        // SAFETY: a live fence and an own event.
        unsafe {
            if fence.GetCompletedValue() < value {
                fence.SetEventOnCompletion(value, self.event).map_err(text)?;
                if WaitForSingleObject(self.event, 5000).0 != 0 {
                    return Err(format!("the graphics card did not finish: {:?}", self.device.GetDeviceRemovedReason()));
                }
            }
        }
        Ok(())
    }
}

pub fn transitions(list: &ID3D12GraphicsCommandList4, changes: &[(&ID3D12Resource, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)]) {
    let mut barriers: Vec<D3D12_RESOURCE_BARRIER> = changes
        .iter()
        .filter(|(_, before, after)| before != after)
        .map(|&(resource, before, after)| D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        })
        .collect();
    if barriers.is_empty() {
        return;
    }
    // SAFETY: the resources are alive; the references taken for the descriptions are given back.
    unsafe {
        list.ResourceBarrier(&barriers);
        for barrier in &mut barriers {
            let inner = &mut *barrier.Anonymous.Transition;
            std::mem::ManuallyDrop::drop(&mut inner.pResource);
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        self.idle();
        // SAFETY: own event.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

pub struct Texture {
    pub resource: ID3D12Resource,
    pub srv: u32,
    pub uav: u32,
}

pub fn heap(kind: D3D12_HEAP_TYPE) -> D3D12_HEAP_PROPERTIES {
    D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() }
}

pub fn texture_description(size: [u32; 2], format: DXGI_FORMAT, mips: u16, layers: u16, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: layers,
        MipLevels: mips,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
    }
}

fn buffer_on(
    device: &ID3D12Device5, kind: D3D12_HEAP_TYPE, size: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, String> {
    let description = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: a complete description.
    unsafe {
        device
            .CreateCommittedResource(&heap(kind), D3D12_HEAP_FLAG_NONE, &description, state, None, &mut resource)
            .map_err(|e| format!("a buffer of {size} bytes: {}", text(e)))?;
    }
    resource.ok_or_else(|| "no buffer".into())
}

/// For places that take any COM object.
#[allow(dead_code)]
pub fn unknown<T: Interface>(object: &T) -> Option<IUnknown> {
    object.cast().ok()
}
