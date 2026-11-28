mod job {
    use uima_metrics::{Counter, metrics};

    #[metrics(labels(job_name: &str))]
    pub struct Labelled {
        /// Runs.
        #[metric(name = "job_runs_total")]
        runs: Counter,
    }

    #[metrics]
    pub struct Unlabelled {
        /// Tries.
        #[metric(name = "job_tries_total")]
        tries: Counter,
    }

    #[metrics(labels(job_name: &str))]
    struct HiddenLabelled {
        /// Runs.
        #[metric(name = "job_hidden_runs_total")]
        pub runs: Counter,
    }

    #[metrics]
    struct Hidden {
        /// Tries.
        #[metric(name = "job_hidden_tries_total")]
        pub tries: Counter,
    }
}

fn takes(_: job::HiddenLabelled, _: job::Hidden) {}

fn main() {
    job::Labelled::with("purge").runs().increment(1);
    job::Unlabelled::tries().increment(1);
}
