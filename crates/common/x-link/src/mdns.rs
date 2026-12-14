use futures_lite::stream::Boxed;
use iroh::address_lookup::{
    AddrFilter, AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, EndpointData,
    Error, Item, UserData,
};
use iroh::{Endpoint, EndpointId};
use iroh_mdns_address_lookup::MdnsAddressLookup;

#[derive(Debug)]
pub(crate) struct LanLookup {
    pub advertise: bool,
}

impl AddressLookupBuilder for LanLookup {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> Result<impl AddressLookup, AddressLookupBuilderError> {
        let lookup = MdnsAddressLookup::builder()
            .service_name("xsh")
            .advertise(self.advertise)
            .addr_filter(AddrFilter::ip_only())
            .build(endpoint.id())?;
        let fingerprint = crate::fingerprint(endpoint.id())
            .parse()
            .expect("a short fingerprint fits in a TXT record");
        Ok(LanAddresses {
            lookup,
            fingerprint,
        })
    }
}

#[derive(Debug)]
struct LanAddresses {
    lookup: MdnsAddressLookup,
    fingerprint: UserData,
}

impl AddressLookup for LanAddresses {
    fn publish(&self, data: &EndpointData) {
        self.lookup
            .publish(&data.clone().with_user_data(self.fingerprint.clone()));
    }

    fn resolve(&self, endpoint_id: EndpointId) -> Option<Boxed<Result<Item, Error>>> {
        self.lookup.resolve(endpoint_id)
    }
}
