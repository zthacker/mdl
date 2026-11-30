defmodule MDL.Native.Location do
  @moduledoc false
  # Where a Hex install downloads its native library from (lib/mdl/native.ex):
  #
  # - the URL in MDL_NATIVE_URL, when it's set and not empty, with no
  #   headers, whatever the config says;
  # - else `config :mdl, native_url: url` or `{url, headers}`;
  # - else this version's GitHub release.
  #
  # `{version}` in the URL is the package's version, and the library's file
  # name is appended to its path. A header's value is a string, or
  # `{:env, name}`, read from that environment variable when the library is
  # downloaded: compile-time config goes wherever the app's config goes, a
  # release's sys.config included, so a token belongs in a variable whose
  # name alone the config holds. RustlerPrecompiled calls url/1 as
  # MDL.Native compiles, once for each file it downloads. It writes its
  # options to a metadata file in plain text, and through this callback
  # those hold only this module's name. The checksum file decides which
  # library loads, wherever it comes from.

  @version Mix.Project.config()[:version]
  @release "https://github.com/zthacker/mdl/releases/download/v{version}"

  @doc false
  # RustlerPrecompiled's `base_url` callback: the file's URL and headers,
  # each `{:env, name}` read now.
  def url(file_name) do
    {base, headers} = location(env(), Application.get_env(:mdl, :native_url), @version)
    {append(base, file_name), Enum.map(headers, &header/1)}
  end

  @doc false
  # The location's URL, `{version}` replaced, and its headers, from the
  # env var's value, the config's, and the package's version.
  def location(env, config, version) do
    {url, headers, source} =
      cond do
        env != nil -> {env, [], "MDL_NATIVE_URL"}
        config != nil -> configured(config)
        true -> {@release, [], "the release's URL"}
      end

    url = String.replace(url, "{version}", version)
    uri = URI.parse(url)

    # Never the URL itself in the message: its query or user info may hold a
    # token.
    if uri.scheme not in ["http", "https"] or uri.host in [nil, ""] do
      raise ArgumentError, "#{source} must be an http or https URL"
    end

    {url, headers}
  end

  @doc false
  # A fingerprint of where the library comes from, which MDL.Native keeps
  # to see whether it's changed: the env var and the config's URL, never
  # its headers, which don't change what's downloaded.
  def fingerprint do
    url =
      case Application.get_env(:mdl, :native_url) do
        {url, _headers} -> url
        other -> other
      end

    :erlang.phash2({env(), url})
  end

  # MDL_NATIVE_URL, empty as unset.
  defp env do
    case System.get_env("MDL_NATIVE_URL") do
      "" -> nil
      url -> url
    end
  end

  @shape "config :mdl, :native_url must be a URL, or {URL, headers} with headers a list " <>
           "of {name, value}, each value a string or {:env, name}"

  defp configured(url) when is_binary(url), do: {url, [], "config :mdl, :native_url"}

  defp configured({url, headers}) when is_binary(url) and is_list(headers) do
    if Enum.all?(headers, &header?/1) do
      {url, headers, "config :mdl, :native_url"}
    else
      raise ArgumentError, @shape
    end
  end

  # The value isn't shown: it may be headers with a token.
  defp configured(_), do: raise(ArgumentError, @shape)

  defp header?({name, value}) when is_binary(name) and is_binary(value), do: true
  defp header?({name, {:env, var}}) when is_binary(name) and is_binary(var), do: true
  defp header?(_), do: false

  # A header with its value, read from its variable if the config names
  # one. Unset or empty, the variable is an error naming it and the header.
  defp header({name, {:env, var}}) do
    case System.get_env(var) do
      value when value not in [nil, ""] ->
        {name, value}

      _ ->
        raise ArgumentError,
              "config :mdl, :native_url reads header #{name} from #{var}, which isn't set"
    end
  end

  defp header({_name, _value} = header), do: header

  # The file under the URL's path, as RustlerPrecompiled appends a file
  # name to a URL it's given.
  defp append(base, file_name) do
    uri = URI.parse(base)
    URI.to_string(%{uri | path: Path.join(uri.path || "/", file_name)})
  end
end
