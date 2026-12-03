class Sahasra < Formula
  desc "Local-first multi-engine AI browser runtime and control plane"
  homepage "https://github.com/EazyLee30/sahasra"
  url "https://github.com/EazyLee30/sahasra/archive/refs/tags/v1.1.0.tar.gz"
  # PLACEHOLDER: replace with `shasum -a 256` of the published v1.1.0 release tarball before tap release.
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "Apache-2.0"
  head "https://github.com/EazyLee30/sahasra.git", branch: "main"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/sahasra-cli")
    system "cargo", "install", *std_cargo_args(path: "crates/sahasrad")
  end

  service do
    run [opt_bin/"sahasrad"]
    keep_alive crashed: true
    process_type :background
    log_path var/"log/sahasrad.out.log"
    error_log_path var/"log/sahasrad.err.log"
    environment_variables RUST_LOG: "info", PATH: std_service_path_env
  end

  def caveats
    <<~EOS
      Sahasra stores local runtime state in ~/.sahasra (mode 0700) and exposes
      the local control plane exclusively over a 0600 Unix Domain Socket at:
        ~/.sahasra/sahasrad.sock

      No public TCP port is opened by default. Override paths with SAHASRA_HOME
      or SAHASRA_SOCKET when needed.

      To start sahasrad automatically at login via Homebrew Services:
        brew services start sahasra

      Or manage the daemon manually:
        sahasra start
        sahasra status
        sahasra stop
    EOS
  end

  test do
    assert_predicate bin/"sahasra", :exist?
    assert_predicate bin/"sahasra", :executable?
    assert_predicate bin/"sahasrad", :exist?
    assert_predicate bin/"sahasrad", :executable?
  end
end
