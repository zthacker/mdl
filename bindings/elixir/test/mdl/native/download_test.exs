defmodule MDL.Native.DownloadTest do
  # The native library as a Hex install gets it (lib/mdl/native.ex,
  # MDL.Native.Location). A project that depends on a copy of the package
  # as Hex ships it, with a checksum file and no native source, compiles
  # against a server on 127.0.0.1: it downloads the library from where
  # MDL_NATIVE_URL or `config :mdl, :native_url` says, loads it and opens a
  # store, and a library whose checksum isn't the package's fails the
  # compile. The library is this checkout's own build, packed under the
  # release's name for it. Each project has its own download cache
  # (RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH), so the machine's isn't touched,
  # and gets rustler_precompiled from the binding's deps, so it's offline.
  use ExUnit.Case, async: true

  alias MDL.Test.{FileServer, Fixtures}

  @moduletag timeout: 600_000

  @binding Path.expand("../../..", __DIR__)

  setup context do
    work = Path.join([Mix.Project.build_path(), "mdl-download", slug(context.test)])
    File.rm_rf!(work)
    File.mkdir_p!(work)
    version = Mix.Project.config()[:version]

    # The name the release gives this platform's library: MDL.Native's NIF
    # version, 2.15, and the target RustlerPrecompiled picks.
    {:ok, "nif-" <> target} = RustlerPrecompiled.target()
    [_nif_version, triple] = String.split(target, "-", parts: 2)
    name = "libmdl_nif-v#{version}-nif-2.15-#{triple}.so"

    # The library this run loaded: one built from source, mdl_nif.so, or,
    # when scripts/nif.sh tests a release's library as a Hex install loads
    # it, that one under the release's name. lib/mdl/native.ex's rule: a
    # precompiled library unless MDL_BUILD is set or there's no checksum
    # file. (Others may linger in the directory from earlier runs.)
    precompiled =
      System.get_env("MDL_BUILD") not in ["1", "true"] and
        File.exists?(Path.join(@binding, "checksum-Elixir.MDL.Native.exs"))

    loaded = if precompiled, do: name, else: "mdl_nif.so"
    library = File.read!(Path.join([:code.priv_dir(:mdl), "native", loaded]))
    archive_path = Path.join(work, "#{name}.tar.gz")
    :ok = :erl_tar.create(archive_path, [{String.to_charlist(name), library}], [:compressed])
    archive = File.read!(archive_path)
    sha256 = :crypto.hash(:sha256, archive) |> Base.encode16(case: :lower)

    package = Path.join(work, "mdl")
    File.mkdir_p!(package)
    File.cp_r!(Path.join(@binding, "lib"), Path.join(package, "lib"))
    File.cp!(Path.join(@binding, "mix.exs"), Path.join(package, "mix.exs"))

    File.write!(
      Path.join(package, "checksum-Elixir.MDL.Native.exs"),
      ~s(%{\n  "#{name}.tar.gz" => "sha256:#{sha256}"\n}\n)
    )

    app = Path.join(work, "app")
    File.mkdir_p!(Path.join(app, "config"))

    File.write!(Path.join(app, "mix.exs"), """
    defmodule Consumer.MixProject do
      use Mix.Project

      def project do
        [
          app: :consumer,
          version: "0.1.0",
          releases: [consumer: [include_erts: false]],
          deps: [
            {:mdl, path: #{inspect(package)}},
            {:rustler_precompiled,
             path: #{inspect(Path.join(@binding, "deps/rustler_precompiled"))}, override: true}
          ]
        ]
      end
    end
    """)

    [
      app: app,
      cache: Path.join(work, "cache"),
      version: version,
      library_name: name,
      library: library,
      archive: archive,
      loaded: Path.join(app, "_build/dev/lib/mdl/priv/native/#{name}")
    ]
  end

  test "downloads from the mirror MDL_NATIVE_URL names, loads the library and opens a store; " <>
         "a path dependency compiles again when the env var changes",
       context do
    file = "#{context.library_name}.tar.gz"
    v = context.version

    server =
      FileServer.start!(%{
        "/mirror/v#{v}/#{file}" => context.archive,
        "/moved/#{v}/#{file}" => context.archive
      })

    config!(context, "")
    url = FileServer.url(server, "/mirror/v{version}")
    {output, status} = mix(context, ["compile"], url)
    assert status == 0, output

    assert [%{method: "GET", path: path, headers: headers}] = FileServer.requests(server)
    assert path == "/mirror/v#{v}/#{file}"
    refute List.keymember?(headers, "authorization", 0)
    assert File.read!(context.loaded) == context.library

    store = Fixtures.store(:kitchen)

    script =
      "case MDL.open(#{inspect(store)}) do {:ok, _} -> IO.puts(:opened); e -> IO.inspect(e) end"

    {output, status} = mix(context, ["run", "--no-compile", "-e", script], url)
    assert {status, String.trim(output)} == {0, "opened"}

    # A cached library is used whatever the URL, so the cache goes first.
    File.rm_rf!(context.cache)
    {output, status} = mix(context, ["compile"], FileServer.url(server, "/moved/{version}"))
    assert status == 0, output
    assert List.last(FileServer.requests(server)).path == "/moved/#{v}/#{file}"
  end

  test "sends the header the config reads from a variable, which neither the build nor a " <>
         "release holds; MDL_NATIVE_URL replaces it",
       context do
    file = "#{context.library_name}.tar.gz"
    v = context.version

    server =
      FileServer.start!(%{
        "/private/v#{v}/#{file}" => context.archive,
        "/ci/v#{v}/#{file}" => context.archive
      })

    secret = "t0ken-#{System.unique_integer([:positive])}"
    auth = [{"MDL_TEST_MIRROR_AUTH", "Bearer #{secret}"}]

    config!(
      context,
      "config :mdl, native_url: {#{inspect(FileServer.url(server, "/private/v{version}"))}, " <>
        "[{\"authorization\", {:env, \"MDL_TEST_MIRROR_AUTH\"}}]}"
    )

    {output, status} = mix(context, ["compile"], nil, auth)
    assert status == 0, output
    assert [%{path: path, headers: headers}] = FileServer.requests(server)
    assert path == "/private/v#{v}/#{file}"
    assert List.keyfind(headers, "authorization", 0) == {"authorization", "Bearer #{secret}"}

    # A release holds the app's compile-time config, which names the
    # variable and holds nothing of its value. Read as terms: how
    # sys.config spells a binary depends on the OTP release (OTP 25 writes
    # its bytes as integers).
    {output, status} = mix(context, ["release", "--overwrite", "--quiet"], nil, auth)
    assert status == 0, output
    sys_config = Path.join(context.app, "_build/dev/rel/consumer/releases/0.1.0/sys.config")
    {:ok, [config]} = :file.consult(String.to_charlist(sys_config))
    url = FileServer.url(server, "/private/v{version}")

    assert config[:mdl][:native_url] ==
             {url, [{"authorization", {:env, "MDL_TEST_MIRROR_AUTH"}}]}

    # Not in the build or the release, Mix's manifests, or
    # rustler_precompiled's metadata.
    for dir <- [Path.join(context.app, "_build"), context.cache],
        path <- Path.wildcard(Path.join(dir, "**/*"), match_dot: true),
        File.regular?(path),
        contents <- contents(path) do
      assert :binary.match(contents, secret) == :nomatch, "#{path} holds the token"
    end

    File.rm_rf!(context.cache)
    {output, status} = mix(context, ["compile"], FileServer.url(server, "/ci/v{version}"))
    assert status == 0, output
    last = List.last(FileServer.requests(server))
    assert last.path == "/ci/v#{v}/#{file}"
    refute List.keymember?(last.headers, "authorization", 0)
  end

  test "a library whose checksum isn't the package's fails the compile", context do
    file = "#{context.library_name}.tar.gz"
    # Its last byte, part of gzip's trailer, with one bit flipped.
    last = byte_size(context.archive) - 1

    tampered =
      binary_part(context.archive, 0, last) <> <<Bitwise.bxor(:binary.last(context.archive), 1)>>

    server = FileServer.start!(%{"/mirror/#{file}" => tampered})
    config!(context, "")

    {output, status} = mix(context, ["compile"], FileServer.url(server, "/mirror"))
    assert status != 0
    assert output =~ "the integrity check failed because the checksum of files does not match"
    assert [%{path: "/mirror/" <> ^file}] = FileServer.requests(server)
    refute File.exists?(context.loaded)
  end

  # A file's bytes; for a compiled module, also its literal table and debug
  # info unpacked; and for a config file (a release's sys.config), its
  # terms as text. Each would hide a token from a search of the bytes: the
  # debug info is always compressed and, before OTP 28, the literals too
  # (a literal table whose size field is 0 is stored as it is), and OTP 25
  # writes a config's binaries as lists of byte values.
  defp contents(path) do
    bytes = File.read!(path)

    cond do
      String.ends_with?(path, ".beam") ->
        {:ok, _, chunks} = :beam_lib.all_chunks(String.to_charlist(path))
        [bytes | Enum.flat_map(chunks, &unpacked/1)]

      String.ends_with?(path, ".config") ->
        {:ok, terms} = :file.consult(String.to_charlist(path))
        [bytes, inspect(terms, limit: :infinity, printable_limit: :infinity)]

      true ->
        [bytes]
    end
  end

  defp unpacked({~c"LitT", <<0::32, _::binary>>}), do: []
  defp unpacked({~c"LitT", <<_size::32, packed::binary>>}), do: [:zlib.uncompress(packed)]

  defp unpacked({~c"Dbgi", info}) do
    [inspect(:erlang.binary_to_term(info), limit: :infinity, printable_limit: :infinity)]
  end

  defp unpacked(_chunk), do: []

  defp config!(context, line) do
    File.write!(Path.join(context.app, "config/config.exs"), "import Config\n#{line}\n")
  end

  # Mix in the project, as an app that installed the package from Hex runs
  # it: never building the library, its own download cache, MDL_NATIVE_URL
  # set or not, offline, and no proxy between it and 127.0.0.1; `extra`, any
  # other variables.
  defp mix(context, args, url, extra \\ []) do
    env = [
      {"MIX_ENV", "dev"},
      {"MDL_BUILD", nil},
      {"RUSTLER_PRECOMPILED_FORCE_BUILD_ALL", nil},
      {"RUSTLER_PRECOMPILED_GLOBAL_CACHE_PATH", context.cache},
      {"MDL_NATIVE_URL", url},
      {"HEX_OFFLINE", "1"},
      {"HTTP_PROXY", nil},
      {"http_proxy", nil},
      {"HTTPS_PROXY", nil},
      {"https_proxy", nil}
      | extra
    ]

    System.cmd("mix", args, cd: context.app, env: env, stderr_to_stdout: true)
  end

  defp slug(test), do: test |> Atom.to_string() |> String.replace(~r/[^A-Za-z0-9]+/, "-")
end
