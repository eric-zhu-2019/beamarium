defmodule Beamarium.Protocol do
  @moduledoc """
  The core's side of the messages that `beamarium-protocol` defines in Rust.

  Frames carry one JSON object whose `type` names the message. Encoding sorts object keys,
  so the bytes match the Rust encoder and the fixtures in `protocol/fixtures`.
  """

  defmodule Hello do
    @moduledoc false
    @enforce_keys [:os_pid]
    defstruct [:os_pid]
  end

  defmodule OpenWorkspace do
    @moduledoc false
    @enforce_keys [:id, :root]
    defstruct [:id, :root]
  end

  defmodule Workspace do
    @moduledoc false
    @enforce_keys [:id, :root, :projects]
    defstruct [:id, :root, :projects]
  end

  defmodule ToolchainEnv do
    @moduledoc false
    @enforce_keys [:id, :project]
    defstruct [:id, :project]
  end

  defmodule Toolchain do
    @moduledoc false
    @enforce_keys [:id, :project, :env, :otp_major]
    defstruct [:id, :project, :env, :otp_major]
  end

  defmodule Project do
    @moduledoc false
    @enforce_keys [:kind, :path, :apps]
    defstruct [:kind, :path, :apps]
  end

  @kinds %{"mix" => :mix, "umbrella" => :umbrella, "rebar3" => :rebar3}

  def decode(binary) do
    with {:ok, map} <- JSON.decode(binary) do
      from_map(map)
    end
  end

  def encode(message), do: JSON.encode!(to_map(message), &encode_sorted/2)

  defp from_map(%{"type" => "hello", "os_pid" => pid}) when is_integer(pid),
    do: {:ok, %Hello{os_pid: pid}}

  defp from_map(%{"type" => "open_workspace", "id" => id, "root" => root})
       when is_integer(id) and is_binary(root),
       do: {:ok, %OpenWorkspace{id: id, root: root}}

  defp from_map(%{"type" => "workspace", "id" => id, "root" => root, "projects" => projects})
       when is_integer(id) and is_binary(root) and is_list(projects) do
    parsed = Enum.map(projects, &project/1)

    if Enum.all?(parsed, &is_struct(&1, Project)),
      do: {:ok, %Workspace{id: id, root: root, projects: parsed}},
      else: {:error, {:bad_message, projects}}
  end

  defp from_map(%{"type" => "toolchain_env", "id" => id, "project" => project})
       when is_integer(id) and is_binary(project),
       do: {:ok, %ToolchainEnv{id: id, project: project}}

  defp from_map(%{
         "type" => "toolchain",
         "id" => id,
         "project" => project,
         "env" => env,
         "otp_major" => otp_major
       })
       when is_integer(id) and is_binary(project) and is_map(env) and
              (is_nil(otp_major) or otp_major in 0..255) do
    if Enum.all?(env, fn {k, v} -> is_binary(k) and is_binary(v) end),
      do: {:ok, %Toolchain{id: id, project: project, env: env, otp_major: otp_major}},
      else: {:error, {:bad_message, env}}
  end

  defp from_map(other), do: {:error, {:bad_message, other}}

  defp project(%{"kind" => kind, "path" => path, "apps" => apps} = project)
       when is_map_key(@kinds, kind) and is_binary(path) and is_list(apps) do
    if Enum.all?(apps, &is_binary/1),
      do: %Project{kind: Map.fetch!(@kinds, kind), path: path, apps: apps},
      else: project
  end

  defp project(other), do: other

  defp to_map(%Hello{os_pid: pid}), do: %{"type" => "hello", "os_pid" => pid}

  defp to_map(%OpenWorkspace{id: id, root: root}),
    do: %{"type" => "open_workspace", "id" => id, "root" => root}

  defp to_map(%Workspace{id: id, root: root, projects: projects}) do
    %{
      "type" => "workspace",
      "id" => id,
      "root" => root,
      "projects" =>
        Enum.map(
          projects,
          &%{"kind" => Atom.to_string(&1.kind), "path" => &1.path, "apps" => &1.apps}
        )
    }
  end

  defp to_map(%ToolchainEnv{id: id, project: project}),
    do: %{"type" => "toolchain_env", "id" => id, "project" => project}

  defp to_map(%Toolchain{id: id, project: project, env: env, otp_major: otp_major}) do
    %{
      "type" => "toolchain",
      "id" => id,
      "project" => project,
      "env" => env,
      "otp_major" => otp_major
    }
  end

  defp encode_sorted(map, encoder) when is_map(map) and not is_struct(map),
    do: :json.encode_key_value_list(Enum.sort(Map.to_list(map)), encoder)

  defp encode_sorted(term, encoder), do: JSON.protocol_encode(term, encoder)
end
