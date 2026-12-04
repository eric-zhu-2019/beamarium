defmodule Beamarium.ProtocolServer do
  @moduledoc """
  Owns the shell's socket. The core lives exactly as long as this connection.
  """
  use GenServer
  require Logger

  alias Beamarium.{Protocol, Toolchain, Workspace}
  alias Beamarium.Protocol.{Hello, OpenWorkspace, ToolchainEnv}

  def start_link(path), do: GenServer.start_link(__MODULE__, path, name: __MODULE__)

  @impl true
  def init(path) do
    {:ok, socket} = :gen_tcp.connect({:local, path}, 0, [:binary, packet: 4, active: true])
    :ok = :gen_tcp.send(socket, Protocol.encode(%Hello{os_pid: String.to_integer(System.pid())}))
    {:ok, socket}
  end

  @impl true
  def handle_info({:tcp, socket, frame}, socket) do
    case Protocol.decode(frame) do
      {:ok, %OpenWorkspace{} = request} ->
        _ = :gen_tcp.send(socket, Protocol.encode(handle(request)))

      # Resolving runs mise and erl, which take a few hundred ms, so it does not hold up
      # other requests.
      {:ok, %ToolchainEnv{} = request} ->
        Task.start(fn -> :gen_tcp.send(socket, Protocol.encode(handle(request))) end)

      {:ok, other} ->
        Logger.warning("dropped message the shell should not send: #{inspect(other)}")

      {:error, reason} ->
        Logger.warning("dropped frame: #{inspect(reason)}")
    end

    {:noreply, socket}
  end

  def handle_info({:tcp_closed, socket}, socket) do
    System.stop(0)
    {:noreply, socket}
  end

  defp handle(%OpenWorkspace{id: id, root: root}),
    do: %Protocol.Workspace{id: id, root: root, projects: Workspace.detect(root)}

  defp handle(%ToolchainEnv{id: id, project: project}) do
    %{env: env, otp_major: otp_major} = Toolchain.resolve(project)
    %Protocol.Toolchain{id: id, project: project, env: env, otp_major: otp_major}
  end
end
