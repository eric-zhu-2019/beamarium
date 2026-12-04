defmodule Beamarium.ProtocolFixturesTest do
  use ExUnit.Case, async: true

  alias Beamarium.Protocol

  @fixtures Path.expand("../../../protocol/fixtures", __DIR__)

  test "every fixture parses into a domain struct and re-encodes byte for byte" do
    files = Path.wildcard(Path.join(@fixtures, "*.json"))

    assert Enum.map(files, &Path.basename/1) ==
             ~w(hello.json open_workspace.json toolchain.json toolchain_env.json workspace.json)

    for file <- files do
      bytes = File.read!(file)
      assert {:ok, message} = Protocol.decode(bytes), file
      assert is_struct(message), file
      assert Protocol.encode(message) == bytes, file
    end
  end

  test "a toolchain's otp_major must fit the shell's u8" do
    frame = fn major ->
      JSON.encode!(%{
        "type" => "toolchain",
        "id" => 1,
        "project" => "/p",
        "env" => %{},
        "otp_major" => major
      })
    end

    for major <- [nil, 0, 29, 255] do
      assert {:ok, %Protocol.Toolchain{otp_major: ^major}} = Protocol.decode(frame.(major))
    end

    for major <- [-1, 256, 1.5, "29"] do
      assert {:error, {:bad_message, _}} = Protocol.decode(frame.(major)), inspect(major)
    end
  end

  test "a frame of an unknown type is an error, not a crash" do
    assert {:error, {:bad_message, _}} = Protocol.decode(~s({"type":"nope"}))
  end
end
