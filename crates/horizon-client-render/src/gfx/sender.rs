//! Closes, submits and presents a finished frame on a thread of its own.
//!
//! On the RG DS that is 8 of the 18 ms a frame takes the render thread, with a core to
//! spare: the next frame's tick, chunk uploads and HUD run meanwhile. Whatever else
//! submits, writes to the queue or touches a surface waits for it first
//! (`Renderer::settle`), so the GPU sees everything in the order it always did.
use super::Renderer;
use std::sync::mpsc::{Receiver, Sender as Tx, channel};

struct Job {
    queue: wgpu::Queue,
    encoder: wgpu::CommandEncoder,
    frames: [Option<wgpu::SurfaceTexture>; 2],
}
pub(super) struct Sender {
    jobs: Option<Tx<Job>>,
    sent: Receiver<wgpu::SubmissionIndex>,
    busy: bool,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Sender {
    fn new() -> std::io::Result<Self> {
        // The render thread itself, and the one it waits for.
        horizon_threads::drawing_current();
        let (jobs, todo) = channel::<Job>();
        let (done, sent) = channel();
        let thread = std::thread::Builder::new()
            .name("Frame sender".into())
            .spawn(move || {
                horizon_threads::drawing_current();
                for Job {
                    queue,
                    encoder,
                    frames,
                } in todo
                {
                    let submission = queue.submit([encoder.finish()]);
                    for frame in frames.into_iter().flatten() {
                        queue.present(frame);
                    }
                    if done.send(submission).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            sent,
            busy: false,
            thread: Some(thread),
        })
    }
    /// The submission of the frame sent last, once it is presented.
    fn wait(&mut self) -> Option<wgpu::SubmissionIndex> {
        if !std::mem::take(&mut self.busy) {
            return None;
        }
        match self.sent.recv() {
            Ok(submission) => Some(submission),
            // It panicked, as submitting here would have.
            Err(_) => match self.thread.take().map(|t| t.join()) {
                Some(Err(panic)) => std::panic::resume_unwind(panic),
                _ => None,
            },
        }
    }
}
impl Drop for Sender {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Renderer {
    /// Waits until the frame sent last is submitted and presented.
    pub(super) fn settle(&mut self) {
        if let Some(submission) = self.sender.as_mut().and_then(Sender::wait) {
            self.in_flight.push_back(submission);
        }
    }
    /// Sends the frame, or gives it back to be submitted here.
    pub(super) fn send(
        &mut self,
        encoder: wgpu::CommandEncoder,
        frames: [Option<wgpu::SurfaceTexture>; 2],
    ) -> Result<(), (wgpu::CommandEncoder, [Option<wgpu::SurfaceTexture>; 2])> {
        self.settle();
        if self.sender.is_none() {
            self.sender = Sender::new().ok();
        }
        let Some((sender, jobs)) = self
            .sender
            .as_mut()
            .and_then(|s| Some((s.jobs.clone()?, s)))
            .map(|(jobs, s)| (s, jobs))
        else {
            return Err((encoder, frames));
        };
        let job = Job {
            queue: self.queue.clone(),
            encoder,
            frames,
        };
        match jobs.send(job) {
            Ok(()) => {
                sender.busy = true;
                Ok(())
            }
            Err(e) => Err((e.0.encoder, e.0.frames)),
        }
    }
    /// Developer A/B control.
    pub fn set_sender(&mut self, on: bool) {
        self.settle();
        self.sender_on = on;
    }
}
