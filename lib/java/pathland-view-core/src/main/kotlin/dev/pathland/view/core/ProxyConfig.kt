package dev.pathland.view.core

import java.util.Objects

/**
 * The immutable configuration of a `PROXY_VIEW`.
 *
 * Holds the origin server's base endpoint, the origin route to render, the name
 * of the credential the proxy presents, and whether the origin subtree is
 * embedded during SSR. All are app-configured; the origin endpoint is never
 * taken from client input.
 *
 * [ssrSnapshot] defaults to `true` so an SSR document contains the origin
 * subtree (crawler/SEO-friendly). An app that does not need the proxied content
 * in the first paint can set it to `false`: SSR renders the placeholder and the
 * live connection hydrates the origin subtree.
 */
data class ProxyConfig @JvmOverloads constructor(
    val endpoint: String,
    val route: String?,
    val credential: String?,
    val ssrSnapshot: Boolean = true,
) {
    init {
        Objects.requireNonNull(endpoint, "endpoint")
        require(endpoint.isNotBlank()) { "proxy endpoint must not be blank" }
    }

    fun endpoint(): String = endpoint
    fun route(): String = route ?: "/"
    fun credential(): String? = credential
    fun ssrSnapshot(): Boolean = ssrSnapshot

    companion object {
        @JvmStatic
        fun of(endpoint: String, route: String?, credential: String?): ProxyConfig =
            ProxyConfig(endpoint, if (route.isNullOrBlank()) "/" else route, credential)

        @JvmStatic
        fun of(
            endpoint: String,
            route: String?,
            credential: String?,
            ssrSnapshot: Boolean,
        ): ProxyConfig =
            ProxyConfig(
                endpoint,
                if (route.isNullOrBlank()) "/" else route,
                credential,
                ssrSnapshot,
            )
    }
}
