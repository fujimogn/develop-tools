fn main() {
    std::process::exit(develop_release::changelog_migrate::run(
        std::env::args().skip(1).collect(),
    ));
}
