use crate::elf::Executable;
use crate::machine::log;
use crate::memory::PAGE_BYTES;
use crate::paging;
use crate::storage::{FILE_BYTES, Storage};
use crate::user::{self, Context, Outcome};
use crate::user_files::FileTable;

const QUANTUM_TICKS: u64 = 2;
const MAX_SLICES: usize = 128;

struct Job {
    context: Context,
    code: [u8; FILE_BYTES],
    code_len: usize,
    data: [u8; PAGE_BYTES],
    stack: [u8; PAGE_BYTES],
    files: FileTable,
    outcome: Outcome,
    preempted: bool,
    finished: bool,
}

impl Job {
    fn new(executable: Executable<'_>, argument: u64) -> Self {
        let mut job = Self {
            context: Context::new(argument, executable.entry_offset),
            code: [0; FILE_BYTES],
            code_len: executable.code.len(),
            data: [0; PAGE_BYTES],
            stack: [0; PAGE_BYTES],
            files: FileTable::new(),
            outcome: Outcome::new(),
            preempted: false,
            finished: false,
        };
        job.code[..job.code_len].copy_from_slice(executable.code);
        job.data[..executable.data.len()].copy_from_slice(executable.data);
        job
    }

    fn builtin(argument: u64) -> Self {
        Self::new(
            Executable {
                code: user::job_image(),
                data: &[],
                entry_offset: 0,
            },
            argument,
        )
    }
}

pub struct Queue {
    jobs: [Option<Job>; 2],
    next: usize,
    remaining: usize,
}

impl Queue {
    pub fn new() -> Self {
        Self::with_jobs([Some(Job::builtin(1)), Some(Job::builtin(2))])
    }

    pub fn executable(executable: Executable<'_>) -> Self {
        Self::with_jobs([Some(Job::new(executable, 0)), None])
    }

    fn with_jobs(jobs: [Option<Job>; 2]) -> Self {
        Self {
            jobs,
            next: 0,
            remaining: MAX_SLICES,
        }
    }

    pub fn step(&mut self, volume: &Storage) -> bool {
        let index = if self.jobs[self.next]
            .as_ref()
            .is_some_and(|job| !job.finished)
        {
            self.next
        } else {
            1 - self.next
        };
        self.next = 1 - index;
        self.remaining -= 1;
        let job = self.jobs[index].as_mut().expect("active background job");
        let id = index + 1;
        paging::install_user_image(&job.code[..job.code_len], &job.data);
        paging::restore_user_stack(&job.stack);
        let status = user::run_slice(
            &mut job.context,
            volume,
            &mut job.files,
            &mut job.outcome,
            QUANTUM_TICKS,
        );
        if status == user::PREEMPTED {
            paging::save_user_memory(&mut job.data, &mut job.stack);
            if !job.preempted {
                job.preempted = true;
                log(format_args!("jobs: task {id} preempted\n"));
            }
        } else {
            job.finished = true;
            log(format_args!("jobs: task {id} exited {status}\n"));
        }
        if self.remaining != 0 && self.jobs.iter().flatten().any(|job| !job.finished) {
            return false;
        }
        log(format_args!("jobs: complete\n"));
        true
    }

    pub fn outcomes(&self) -> impl Iterator<Item = (usize, &Outcome, bool)> {
        self.jobs.iter().enumerate().filter_map(|(index, job)| {
            job.as_ref()
                .map(|job| (index + 1, &job.outcome, job.finished))
        })
    }
}
