use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match dsh_web_host::Args::parse(&argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("dsh-web-host: {message}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("dsh-web-host: cannot start the runtime: {error}");
            return ExitCode::from(2);
        }
    };
    match runtime.block_on(dsh_web_host::run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("dsh-web-host: {message}");
            ExitCode::FAILURE
        }
    }
}
