FROM stalwartlabs/stalwart:v1.0.3

# Starts with the store already named, so Stalwart skips its setup wizard;
# setup.sh configures the rest through the management API on first start.
COPY --chown=stalwart:stalwart config.json /opt/demo/config.json
COPY setup.sh /opt/demo/setup.sh

ENTRYPOINT ["/opt/demo/setup.sh"]
