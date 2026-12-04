defmodule Beamarium.ToolchainTest do
  # Sets MISE_TRUSTED_CONFIG_PATHS, which every test's mise run inherits.
  use ExUnit.Case, async: false

  alias Beamarium.Toolchain

  @moduletag :tmp_dir

  setup %{tmp_dir: root} do
    previous = System.get_env("MISE_TRUSTED_CONFIG_PATHS")
    System.put_env("MISE_TRUSTED_CONFIG_PATHS", root)

    on_exit(fn ->
      if previous,
        do: System.put_env("MISE_TRUSTED_CONFIG_PATHS", previous),
        else: System.delete_env("MISE_TRUSTED_CONFIG_PATHS")
    end)
  end

  @tag :mise
  test "a mise.toml pin sets the PATH and the OTP major", %{tmp_dir: root} do
    {version, major} = installed_erlang()
    File.write!(Path.join(root, "mise.toml"), ~s([tools]\nerlang = "#{version}"\n))

    assert %{env: env, otp_major: ^major} = Toolchain.resolve(root)
    assert pinned_erlang_first?(env, version)
  end

  @tag :mise
  test "a .tool-versions pin sets the PATH and the OTP major", %{tmp_dir: root} do
    {version, major} = installed_erlang()
    File.write!(Path.join(root, ".tool-versions"), "erlang #{version}\n")

    assert %{env: env, otp_major: ^major} = Toolchain.resolve(root)
    assert pinned_erlang_first?(env, version)
  end

  test "no pin and no mise falls back to PATH", %{tmp_dir: root} do
    bin = fake_erl(root, "27")
    path = "#{bin}:/usr/bin:/bin"

    assert Toolchain.resolve(root, mise: false, path: path) ==
             %{env: %{"PATH" => path}, otp_major: 27}
  end

  test "a mise that fails falls back to PATH", %{tmp_dir: root} do
    bin = fake_erl(root, "28")
    path = "#{bin}:/usr/bin:/bin"

    assert Toolchain.resolve(root, mise: Path.join(root, "no-mise"), path: path) ==
             %{env: %{"PATH" => path}, otp_major: 28}
  end

  test "no erl at all has no OTP major", %{tmp_dir: root} do
    assert %{otp_major: nil} = Toolchain.resolve(root, mise: false, path: root)
  end

  defp fake_erl(root, major) do
    bin = Path.join(root, "bin")
    File.mkdir_p!(bin)
    erl = Path.join(bin, "erl")
    File.write!(erl, "#!/bin/sh\nprintf #{major}\n")
    File.chmod!(erl, 0o755)
    bin
  end

  defp installed_erlang do
    {out, 0} = System.cmd("mise", ["latest", "--installed", "erlang"])
    version = String.trim(out)
    {major, _} = Integer.parse(version)
    {version, major}
  end

  defp pinned_erlang_first?(env, version) do
    env["PATH"]
    |> String.split(":")
    |> Enum.find(&String.contains?(&1, "/erlang/"))
    |> String.contains?("/erlang/#{version}/")
  end
end
