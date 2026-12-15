class LazyTree < Formula
  desc "Many cheap git worktrees of one project, each with its own database"
  homepage "https://github.com/WilliamThogersen/lazy-tree"
  license "MIT"

  on_macos do
    on_intel do
      url "https://github.com/WilliamThogersen/lazy-tree/releases/download/v@VERSION@/lazy-tree-macos.tar.gz"
      sha256 "@SHA256_MACOS@"
    end
    on_arm do
      url "https://github.com/WilliamThogersen/lazy-tree/releases/download/v@VERSION@/lazy-tree-macos.tar.gz"
      sha256 "@SHA256_MACOS@"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/WilliamThogersen/lazy-tree/releases/download/v@VERSION@/lazy-tree-linux-x86_64.tar.gz"
      sha256 "@SHA256_LINUX_X86_64@"
    end
    on_arm do
      url "https://github.com/WilliamThogersen/lazy-tree/releases/download/v@VERSION@/lazy-tree-linux-aarch64.tar.gz"
      sha256 "@SHA256_LINUX_AARCH64@"
    end
  end

  def install
    bin.install "lazy-tree"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/lazy-tree --version")
    assert_match "\"os\"", shell_output("#{bin}/lazy-tree doctor --json")
  end
end
